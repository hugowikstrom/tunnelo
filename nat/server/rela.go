package server

import (
	"context"
	"crypto/ed25519"
	"log"
	"net"
	"net/http"
	"net/netip"
	"sync"
	"sync/atomic"
	"time"

	"github.com/coder/websocket"
	"github.com/hugowikstrom/tunnelo/nat/delat"
	"github.com/hugowikstrom/tunnelo/nat/vag"
	"golang.org/x/time/rate"
)

// Relae skickar vidare krypterade paket mellan datorer i samma nät. Det har
// ingen databas: allt det behöver står i biljetten. Fler reläer är bara fler
// processer, var som helst.
type Relae struct {
	Publik ed25519.PublicKey
	Takt   int // byte per sekund och dator

	mu    sync.RWMutex
	uppe  map[relaAdr]*relaKlient
	perIP map[string]int
	Byte  atomic.Int64
	Kast  atomic.Int64
	iKo   atomic.Int64
}

type relaAdr struct {
	nat int64
	wg  delat.Nyckel
}

type relaKlient struct {
	ut   chan []byte
	kvar atomic.Int64 // byte i kön
	av   context.CancelFunc
}

// Kön till en mottagare hålls kort: ett gammalt paket är sämre än ett tappat.
const (
	koMax  = 1 << 20
	koAlla = 256 << 20
)

func (h *Relae) lagg(m *relaKlient, b []byte) {
	n := int64(len(b))
	if m.kvar.Load()+n > koMax || h.iKo.Load()+n > koAlla {
		h.Kast.Add(1)
		return
	}
	m.kvar.Add(n)
	h.iKo.Add(n)
	select {
	case m.ut <- b:
	default:
		m.kvar.Add(-n)
		h.iKo.Add(-n)
		h.Kast.Add(1)
	}
}

const maxPerIP = 200

func NyttRela(k ed25519.PublicKey, takt int) *Relae {
	return &Relae{Publik: k, Takt: takt, uppe: map[relaAdr]*relaKlient{}, perIP: map[string]int{}}
}

func (h *Relae) Antal() int { h.mu.RLock(); defer h.mu.RUnlock(); return len(h.uppe) }

func (h *Relae) Registrera(m *http.ServeMux) {
	m.HandleFunc("GET /api/nat/rela/ping", func(w http.ResponseWriter, r *http.Request) { w.WriteHeader(204) })
	m.HandleFunc("GET /api/nat/rela", h.klient)
}

func (h *Relae) klient(w http.ResponseWriter, r *http.Request) {
	b, err := delat.LasBiljett(bararen(r), h.Publik, time.Now())
	if err != nil {
		fel(w, 401, err.Error())
		return
	}
	ip := KlientIP(r)
	h.mu.Lock()
	if h.perIP[ip] >= maxPerIP {
		h.mu.Unlock()
		fel(w, 429, "för många anslutningar")
		return
	}
	h.perIP[ip]++
	h.mu.Unlock()
	defer func() {
		h.mu.Lock()
		if h.perIP[ip]--; h.perIP[ip] <= 0 {
			delete(h.perIP, ip)
		}
		h.mu.Unlock()
	}()
	ws, err := websocket.Accept(w, r, &websocket.AcceptOptions{CompressionMode: websocket.CompressionDisabled})
	if err != nil {
		return
	}
	defer ws.CloseNow()
	ws.SetReadLimit(delat.BuntMax + 4096)
	// Förbindelsen lever bara så länge biljetten gäller. En borttagen dator är
	// därmed ute senast då, och de andra har redan glömt dess nyckel.
	// Datorn skickar en ny biljett i tid, och då flyttas slutet fram.
	ctx, av := context.WithCancel(r.Context())
	defer av()
	slut := time.AfterFunc(time.Until(time.Unix(b.Ut, 0)), av)
	defer slut.Stop()
	jag := relaAdr{b.Nat, b.WG}
	k := &relaKlient{ut: make(chan []byte, 256), av: av}
	h.mu.Lock()
	if g := h.uppe[jag]; g != nil {
		g.av()
	}
	h.uppe[jag] = k
	h.mu.Unlock()
	defer func() {
		h.mu.Lock()
		if h.uppe[jag] == k {
			delete(h.uppe, jag)
		}
		h.mu.Unlock()
	}()
	go func() {
		defer func() {
			av()
			time.Sleep(time.Second) // den som just hittade oss hinner lägga i kön
			h.iKo.Add(-k.kvar.Load())
		}()
		h.skriv(ctx, ws, k)
	}()

	lim := rate.NewLimiter(rate.Limit(h.Takt), max(h.Takt/4, 2*delat.BuntMax))
	for {
		typ, d, err := ws.Read(ctx)
		if err != nil {
			return
		}
		if typ == websocket.MessageText {
			ny, err := delat.LasBiljett(string(d), h.Publik, time.Now())
			if err != nil || ny.WG != b.WG || ny.Nat != b.Nat {
				return
			}
			slut.Reset(time.Until(time.Unix(ny.Ut, 0)))
			continue
		}
		if lim.WaitN(ctx, len(d)) != nil {
			return
		}
		h.Byte.Add(int64(len(d)))
		// Paketen till samma mottagare skickas vidare som en bunt.
		var till delat.Nyckel
		var bunt []byte
		skicka := func() {
			if len(bunt) == 0 {
				return
			}
			h.mu.RLock()
			m := h.uppe[relaAdr{b.Nat, till}]
			h.mu.RUnlock()
			if m != nil {
				h.lagg(m, bunt)
			}
			bunt = nil
		}
		if !delat.DelaPaket(d, func(n delat.Nyckel, p []byte) {
			if n != till {
				skicka()
				till = n
			}
			bunt = delat.LaggPaket(bunt, b.WG, p)
		}) {
			return
		}
		skicka()
	}
}

func (h *Relae) skriv(ctx context.Context, ws *websocket.Conn, k *relaKlient) {
	t := time.NewTicker(30 * time.Second)
	defer t.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-t.C:
			c, av := context.WithTimeout(ctx, 15*time.Second)
			err := ws.Ping(c)
			av()
			if err != nil {
				return
			}
		case b := <-k.ut:
			k.kvar.Add(-int64(len(b)))
			h.iKo.Add(-int64(len(b)))
			c, av := context.WithTimeout(ctx, 15*time.Second)
			err := ws.Write(c, websocket.MessageBinary, b)
			av()
			if err != nil {
				return
			}
		}
	}
}

// Stun svarar på "vilken adress ser du mig som?" över UDP.
func Stun(adr string) error {
	a, err := net.ResolveUDPAddr("udp", adr)
	if err != nil {
		return err
	}
	c, err := net.ListenUDP("udp", a)
	if err != nil {
		return err
	}
	log.Printf("stun på %s", c.LocalAddr())
	go func() {
		b := make([]byte, 1500)
		for {
			n, fran, err := c.ReadFromUDPAddrPort(b)
			if err != nil {
				log.Printf("stun: %v", err)
				return
			}
			if s := vag.StunSvar(b[:n], netip.AddrPortFrom(fran.Addr().Unmap(), fran.Port())); s != nil {
				c.WriteToUDPAddrPort(s, fran)
			}
		}
	}()
	return nil
}
