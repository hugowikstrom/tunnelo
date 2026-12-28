// Package delat är det som klienten och servern måste vara överens om.
package delat

import (
	"crypto/ed25519"
	"crypto/rand"
	"encoding/base64"
	"encoding/binary"
	"encoding/json"
	"errors"
	"net/netip"
	"strings"
	"time"

	"golang.org/x/crypto/curve25519"
)

// Doman är ändelsen på datorernas namn: laptop.tunnelo.
const Doman = "tunnelo"

// Nat är adresserna i nätet. 100.64.0.0/10 går inte: Tailscale kastar sådant
// som inte kommer från dess eget gränssnitt, och de två ska kunna köras samtidigt.
var Nat = netip.MustParsePrefix("10.213.0.0/16")

// OkandEnhet är rubriken som skiljer styrserverns "du är borttagen" från en
// proxy som svarar 401 av egna skäl.
const OkandEnhet = "X-Tunnelo-Okand-Enhet"

// MTU ryms även genom IPv6 och reläet.
const MTU = 1280

// Nyckel är en publik eller privat Curve25519-nyckel.
type Nyckel [32]byte

func (n Nyckel) String() string               { return base64.StdEncoding.EncodeToString(n[:]) }
func (n Nyckel) MarshalText() ([]byte, error) { return []byte(n.String()), nil }
func (n Nyckel) Tom() bool                    { return n == Nyckel{} }

func (n *Nyckel) UnmarshalText(t []byte) error {
	b, err := base64.StdEncoding.DecodeString(string(t))
	if err != nil || len(b) != 32 {
		return errors.New("ogiltig nyckel")
	}
	copy(n[:], b)
	return nil
}

func NyPrivat() (n Nyckel) {
	rand.Read(n[:])
	n[0] &= 248
	n[31] = n[31]&127 | 64
	return
}

func (n Nyckel) Publik() (p Nyckel) {
	b, _ := curve25519.X25519(n[:], curve25519.Basepoint)
	copy(p[:], b)
	return
}

// Hemlig ger en slumpad hemlighet på 256 bitar.
func Hemlig() string {
	b := make([]byte, 32)
	rand.Read(b)
	return base64.RawURLEncoding.EncodeToString(b)
}

// Registrering är det en ny dator berättar om sig själv. Privata nycklar
// skickas aldrig, bara Hemlighet, som är datorns lösenord mot styrservern.
type Registrering struct {
	Namn      string `json:"namn"`
	OS        string `json:"os"`
	Version   string `json:"version"`
	WG        Nyckel `json:"wg"`
	Sok       Nyckel `json:"sok"`
	Hemlighet string `json:"hemlighet"`
	Nyckel    string `json:"nyckel,omitempty"` // engångsnyckel, slipper webbläsaren
}

type RegSvar struct {
	Klar bool   `json:"klar"`
	Kod  string `json:"kod,omitempty"`
	Lank string `json:"lank,omitempty"`
	Fel  string `json:"fel,omitempty"`
}

// Dator är en annan dator i nätet.
type Dator struct {
	ID      int64            `json:"id"`
	Namn    string           `json:"namn"`
	IP      netip.Addr       `json:"ip"`
	OS      string           `json:"os"`
	WG      Nyckel           `json:"wg"`
	Sok     Nyckel           `json:"sok"`
	Adr     []netip.AddrPort `json:"adr,omitempty"`
	Rela    string           `json:"rela,omitempty"`
	Uppe    bool             `json:"uppe"`
	Version string           `json:"version,omitempty"`
}

type Rela struct {
	ID  string `json:"id"`
	URL string `json:"url"`
}

// TillDator skickas av styrservern. Fält som saknas är oförändrade.
type TillDator struct {
	Jag      *Dator   `json:"jag,omitempty"`
	Konto    string   `json:"konto,omitempty"`
	Hel      bool     `json:"hel,omitempty"` // Datorer är hela listan
	Datorer  []Dator  `json:"datorer,omitempty"`
	Bort     []int64  `json:"bort,omitempty"`
	Relaer   []Rela   `json:"relaer,omitempty"`
	Stun     []string `json:"stun,omitempty"`
	Biljett  string   `json:"biljett,omitempty"`
	Utloggad bool     `json:"utloggad,omitempty"`
}

// FranDator är vad datorn berättar när något ändras hos den.
type FranDator struct {
	Adr     []netip.AddrPort `json:"adr"`
	Rela    string           `json:"rela"`
	Version string           `json:"version,omitempty"`
}

// --- Biljetten till reläerna -------------------------------------------------

// Biljett släpper in en dator på alla reläer. Reläet behöver bara
// styrserverns publika nyckel, ingen databas.
type Biljett struct {
	WG  Nyckel `json:"wg"`
	Nat int64  `json:"nat"`
	Ut  int64  `json:"ut"`
}

func (b Biljett) Signera(k ed25519.PrivateKey) string {
	d, _ := json.Marshal(b)
	e := base64.RawURLEncoding
	return e.EncodeToString(d) + "." + e.EncodeToString(ed25519.Sign(k, append([]byte("tunnelo-rela1:"), d...)))
}

func LasBiljett(s string, k ed25519.PublicKey, nu time.Time) (b Biljett, err error) {
	e := base64.RawURLEncoding
	fel := errors.New("ogiltig biljett")
	d, sig, ok := strings.Cut(s, ".")
	if !ok {
		return b, fel
	}
	data, err1 := e.DecodeString(d)
	sg, err2 := e.DecodeString(sig)
	if err1 != nil || err2 != nil || !ed25519.Verify(k, append([]byte("tunnelo-rela1:"), data...), sg) {
		return b, fel
	}
	if json.Unmarshal(data, &b) != nil || nu.Unix() >= b.Ut || b.WG.Tom() {
		return b, fel
	}
	return b, nil
}

// --- Paket genom reläet ------------------------------------------------------

// Ett meddelande är ett eller flera paket: motpartens nyckel, längd, innehåll.
const (
	PaketMax   = 2048
	paketHuvud = 34
	BuntMax    = 64 << 10
)

func LaggPaket(b []byte, n Nyckel, p []byte) []byte {
	b = append(b, n[:]...)
	b = binary.BigEndian.AppendUint16(b, uint16(len(p)))
	return append(b, p...)
}

// DelaPaket anropar f för varje paket. false om bunten är trasig.
func DelaPaket(b []byte, f func(n Nyckel, p []byte)) bool {
	for len(b) > 0 {
		if len(b) < paketHuvud {
			return false
		}
		l := int(binary.BigEndian.Uint16(b[32:]))
		if l == 0 || l > PaketMax || len(b) < paketHuvud+l {
			return false
		}
		f(Nyckel(b[:32]), b[paketHuvud:paketHuvud+l])
		b = b[paketHuvud+l:]
	}
	return true
}

// --- Namn --------------------------------------------------------------------

// NamnMax är det längsta ett datornamn kan vara.
const NamnMax = 40

// RentNamn gör ett datornamn som går att använda i hosts-filen och i adresser.
func RentNamn(s string) string {
	s, _, _ = strings.Cut(strings.ToLower(strings.TrimSpace(s)), ".")
	s = strings.NewReplacer("å", "a", "ä", "a", "ö", "o", "é", "e", "ü", "u", " ", "-", "_", "-").Replace(s)
	var b strings.Builder
	for _, r := range s {
		if r >= 'a' && r <= 'z' || r >= '0' && r <= '9' || r == '-' {
			b.WriteRune(r)
		}
	}
	s = strings.Trim(b.String(), "-")
	if len(s) > NamnMax {
		s = strings.Trim(s[:NamnMax], "-")
	}
	if s == "" || s == "localhost" {
		return "dator"
	}
	return s
}
