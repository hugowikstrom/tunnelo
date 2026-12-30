package vag

import (
	"crypto/rand"
	"encoding/binary"
	"encoding/json"
	"hash/crc32"
	"net/netip"

	"github.com/hugowikstrom/tunnelo/nat/delat"
	"golang.org/x/crypto/nacl/box"
)

// Sökpaketen går på samma uttag som WireGuard och letar en direkt väg.
// De är krypterade mellan de två datorerna, så varken reläet eller någon på
// vägen kan hitta på ett svar. WireGuards paket börjar med 1–4 och STUN med 0–1.
var magi = [6]byte{'T', 'n', 'S', 0xf0, 0x9f, 1}

const (
	sokPing = "ping"
	sokPong = "pong"
	sokRing = "ring" // via relä: här är mina adresser, sök mot dem nu
)

type sokMed struct {
	Typ string           `json:"t"`
	Nr  uint64           `json:"n,omitempty"`
	Sag netip.AddrPort   `json:"s,omitzero"` // pong: adressen pingen kom ifrån
	Adr []netip.AddrPort `json:"a,omitempty"`
}

func arSok(b []byte) bool {
	return len(b) > 6+32+24+box.Overhead && [6]byte(b[:6]) == magi
}

func forsegla(m sokMed, jag, delad *[32]byte) []byte {
	var nonce [24]byte
	rand.Read(nonce[:])
	d, _ := json.Marshal(m)
	ut := append(append(append([]byte{}, magi[:]...), jag[:]...), nonce[:]...)
	return box.SealAfterPrecomputation(ut, d, &nonce, delad)
}

func sokFran(b []byte) delat.Nyckel { return delat.Nyckel(b[6:38]) }

func oppna(b []byte, delad *[32]byte) (m sokMed, ok bool) {
	nonce := [24]byte(b[38:62])
	d, ok := box.OpenAfterPrecomputation(nil, b[62:], &nonce, delad)
	if !ok || json.Unmarshal(d, &m) != nil {
		return m, false
	}
	return m, true
}

// --- STUN (RFC 5389), bara det som behövs för att få veta sin yttre adress ----

const stunKaka = 0x2112A442

type stunNr [12]byte

func stunFraga(nr stunNr) []byte {
	b := make([]byte, 20, 28)
	binary.BigEndian.PutUint16(b, 1)
	binary.BigEndian.PutUint16(b[2:], 8)
	binary.BigEndian.PutUint32(b[4:], stunKaka)
	copy(b[8:], nr[:])
	c := crc32.ChecksumIEEE(b) ^ 0x5354554e
	b = append(b, 0x80, 0x28, 0, 4)
	return binary.BigEndian.AppendUint32(b, c)
}

func arStun(b []byte) bool {
	return len(b) >= 20 && b[0] < 2 && binary.BigEndian.Uint32(b[4:]) == stunKaka
}

func stunLas(b []byte) (nr stunNr, a netip.AddrPort, ok bool) {
	if !arStun(b) || binary.BigEndian.Uint16(b) != 0x0101 {
		return
	}
	copy(nr[:], b[8:20])
	r := b[20:]
	if l := int(binary.BigEndian.Uint16(b[2:])); l < len(r) {
		r = r[:l]
	}
	for len(r) >= 4 {
		t, l := binary.BigEndian.Uint16(r), int(binary.BigEndian.Uint16(r[2:]))
		if len(r) < 4+l {
			return
		}
		v := r[4 : 4+l]
		if t == 0x0020 && l >= 8 {
			port := binary.BigEndian.Uint16(v[2:]) ^ (stunKaka >> 16)
			ip := append([]byte{}, v[4:]...)
			for i := range ip {
				ip[i] ^= b[4+i%16]
			}
			if v[1] == 1 {
				ip = ip[:4]
			}
			if adr, k := netip.AddrFromSlice(ip); k {
				return nr, netip.AddrPortFrom(adr.Unmap(), port), true
			}
			return
		}
		l = (l + 3) &^ 3
		if len(r) < 4+l {
			return
		}
		r = r[4+l:]
	}
	return
}

// StunSvar svarar på en fråga. Används av reläets egen STUN-port.
func StunSvar(b []byte, fran netip.AddrPort) []byte {
	if !arStun(b) || binary.BigEndian.Uint16(b) != 1 {
		return nil
	}
	a := fran.Addr().Unmap()
	ip := a.AsSlice()
	ut := make([]byte, 24, 44)
	binary.BigEndian.PutUint16(ut, 0x0101)
	binary.BigEndian.PutUint16(ut[2:], uint16(8+len(ip)))
	copy(ut[4:20], b[4:20])
	binary.BigEndian.PutUint16(ut[20:], 0x0020)
	binary.BigEndian.PutUint16(ut[22:], uint16(4+len(ip)))
	fam := byte(1)
	if a.Is6() {
		fam = 2
	}
	ut = append(ut, 0, fam)
	ut = binary.BigEndian.AppendUint16(ut, fran.Port()^(stunKaka>>16))
	for i := range ip {
		ut = append(ut, ip[i]^ut[4+i%16])
	}
	return ut
}
