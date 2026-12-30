package main

import (
	"bytes"
	"context"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"log"
	"net/http"
	"net/netip"
	"sync"

	"github.com/coder/websocket"
	"github.com/hugowikstrom/tunnelo/nat/delat"
	"github.com/hugowikstrom/tunnelo/nat/vag"
	"golang.zx2c4.com/wireguard/device"
	"golang.zx2c4.com/wireguard/tun/netstack"
)

// granne är en annan dator i nätet, helt inne i provprogrammet: samma vägval
// och samma WireGuard som klienten, men med en egen nätstack i stället för datorns.
type granne struct {
	IP  netip.Addr
	Nat *netstack.Net
}

func nyGranne(ctx context.Context, server, nyckel string) (*granne, error) {
	wg, sok, hem := delat.NyPrivat(), delat.NyPrivat(), delat.Hemlig()
	j, _ := json.Marshal(delat.Registrering{Namn: "granne", OS: "linux", Version: "prov", WG: wg.Publik(), Sok: sok.Publik(), Hemlighet: hem, Nyckel: nyckel})
	r, err := http.Post(server+"/api/nat/registrera", "application/json", bytes.NewReader(j))
	if err != nil {
		return nil, err
	}
	b, _ := io.ReadAll(r.Body)
	r.Body.Close()
	var sv delat.RegSvar
	if json.Unmarshal(b, &sv) != nil || !sv.Klar {
		return nil, fmt.Errorf("grannen kom inte in: %s", b)
	}
	ws, _, err := websocket.Dial(ctx, server+"/api/nat/styr", &websocket.DialOptions{
		HTTPHeader: http.Header{"Authorization": {"Bearer " + hem}}, CompressionMode: websocket.CompressionDisabled})
	if err != nil {
		return nil, err
	}
	ws.SetReadLimit(4 << 20)
	var m delat.TillDator
	las := func() error {
		_, d, err := ws.Read(ctx)
		if err != nil {
			return err
		}
		m = delat.TillDator{}
		return json.Unmarshal(d, &m)
	}
	if err := las(); err != nil {
		return nil, err
	}
	if m.Jag == nil {
		return nil, fmt.Errorf("servern sa inte vem grannen är")
	}
	g := &granne{IP: m.Jag.IP}
	td, n, err := netstack.CreateNetTUN([]netip.Addr{g.IP}, nil, delat.MTU)
	if err != nil {
		return nil, err
	}
	g.Nat = n
	bind := vag.Ny(wg.Publik(), sok, func(f string, a ...any) { log.Printf("granne: "+f, a...) })
	var skriv sync.Mutex
	sag := func() {
		skriv.Lock()
		defer skriv.Unlock()
		d, _ := json.Marshal(delat.FranDator{Adr: bind.Egna(), Rela: bind.HemRela(), Version: "prov"})
		ws.Write(ctx, websocket.MessageText, d)
	}
	bind.NyaAdr = func([]netip.AddrPort) { go sag() }
	bind.VidNyttHem(func() { go sag() })
	dev := device.NewDevice(td, bind, &device.Logger{Verbosef: device.DiscardLogf, Errorf: func(f string, a ...any) { log.Printf("granne: "+f, a...) }})
	if err := dev.IpcSet("private_key=" + hex.EncodeToString(wg[:]) + "\n"); err != nil {
		return nil, err
	}
	if err := dev.Up(); err != nil {
		return nil, err
	}
	kanda := map[int64]delat.Dator{}
	ta := func() {
		if m.Relaer != nil {
			bind.SattServrar(m.Stun, m.Relaer)
		}
		if m.Biljett != "" {
			bind.SattBiljett(m.Biljett)
		}
		for _, id := range m.Bort {
			if d, ok := kanda[id]; ok {
				dev.IpcSet(fmt.Sprintf("public_key=%s\nremove=true\n", hex.EncodeToString(d.WG[:])))
				bind.Bort(d.WG)
				delete(kanda, id)
			}
		}
		for _, d := range m.Datorer {
			bind.Satt(d)
			if _, fanns := kanda[d.ID]; !fanns {
				if err := dev.IpcSet(fmt.Sprintf("public_key=%s\nreplace_allowed_ips=true\nallowed_ip=%s/32\nendpoint=%s\n", hex.EncodeToString(d.WG[:]), d.IP, d.WG)); err != nil {
					log.Printf("granne: %v", err)
				}
			}
			kanda[d.ID] = d
		}
	}
	ta()
	sag()
	go func() {
		for las() == nil {
			ta()
		}
	}()
	return g, nil
}
