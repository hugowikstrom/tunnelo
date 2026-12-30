// Package vag väljer väg för WireGuards paket: direkt mellan datorerna när det
// går, annars genom ett relä. WireGuard ser bara motparten, aldrig vägen.
//
// Allt börjar på reläet så att det fungerar direkt. Under tiden skickar båda
// sidor sökpaket mot varandras adresser samtidigt, vilket öppnar deras NAT.
// Kommer ett svar flyttas trafiken dit, och slutar svaren går den tillbaka.
package vag

import (
	"math/rand/v2"
	"net"
	"net/netip"
	"slices"
	"sync"
	"sync/atomic"
	"time"

	"github.com/hugowikstrom/tunnelo/nat/delat"
	"golang.org/x/crypto/nacl/box"
	"golang.zx2c4.com/wireguard/conn"
)

const (
	aktivTid  = 60 * time.Second // så länge söks väg efter senaste paketet
	pingTakt  = 3 * time.Second
	tillit    = 8 * time.Second // en direkt väg gäller så länge efter ett svar
	stunTakt  = 25 * time.Second
	maxAdr    = 16
	maxKand   = 32
	koRela    = 1024
	ringaIgen = 5 * time.Second
)

// ingen är adressen på det som kommer via relä.
var ingen netip.AddrPort

type rutt struct {
	adr netip.AddrPort
	ep  conn.Endpoint
	rtt time.Duration
}

// Motpart är en annan dator. Den är också WireGuards "endpoint".
type Motpart struct {
	wg    delat.Nyckel
	sok   delat.Nyckel
	delad [32]byte

	bast   atomic.Pointer[rutt]
	till   atomic.Int64 // bast gäller till (unixnano)
	skick  atomic.Int64 // senaste paketet från oss
	in, ut atomic.Int64
	rela   atomic.Pointer[string]

	// skyddas av Bind.mu
	adr       []netip.AddrPort         // från styrservern och "ring"
	sedda     map[netip.AddrPort]int64 // adresser pingar kommit ifrån
	senPing   time.Time
	senSok    time.Time
	senRing   time.Time
	sokt      int
	borttagen bool
}

func (m *Motpart) ClearSrc()           {}
func (m *Motpart) SrcToString() string { return "" }
func (m *Motpart) SrcIP() netip.Addr   { return netip.Addr{} }
func (m *Motpart) DstToString() string { return m.wg.String() }
func (m *Motpart) DstToBytes() []byte  { return m.wg[:] }
func (m *Motpart) DstIP() netip.Addr {
	if r := m.bast.Load(); r != nil {
		return r.adr.Addr()
	}
	return netip.IPv6Unspecified()
}

func (m *Motpart) direkt() *rutt {
	if r := m.bast.Load(); r != nil && time.Now().UnixNano() < m.till.Load() {
		return r
	}
	return nil
}

type vantarPong struct {
	m    *Motpart
	adr  netip.AddrPort
	tid  time.Time
	svar chan time.Duration // satt av Ping
}

type relaPaket struct {
	fran delat.Nyckel
	data []byte
}

// Bind är WireGuards uttag mot världen.
type Bind struct {
	std       conn.Bind
	sokPrivat delat.Nyckel
	sokPublik [32]byte
	relaer    *relaer
	Log       func(string, ...any)
	// NyaAdr anropas när våra egna adresser ändrats.
	NyaAdr func([]netip.AddrPort)

	mu      sync.Mutex
	mot     map[delat.Nyckel]*Motpart
	motSok  map[delat.Nyckel]*Motpart
	pingar  map[uint64]vantarPong
	port    uint16
	oppen   bool
	stangd  chan struct{}
	stunSrv []string
	stunUte map[stunNr]string
	yttre   map[string]yttreAdr // stunserver -> vad den såg
	egna    []netip.AddrPort
	senStun time.Time
	granss  string

	franAdr sync.Map // netip.AddrPort -> *Motpart
	inRela  chan relaPaket
	slut    chan struct{}
	stang   sync.Once
}

type yttreAdr struct {
	adr netip.AddrPort
	tid time.Time
}

// Ny skapar uttaget. wg är datorns publika WireGuard-nyckel.
func Ny(wg delat.Nyckel, sok delat.Nyckel, logg func(string, ...any)) *Bind {
	b := &Bind{
		std: conn.NewStdNetBind(), sokPrivat: sok, sokPublik: sok.Publik(), Log: logg,
		mot: map[delat.Nyckel]*Motpart{}, motSok: map[delat.Nyckel]*Motpart{},
		pingar: map[uint64]vantarPong{}, stunUte: map[stunNr]string{}, yttre: map[string]yttreAdr{},
		inRela: make(chan relaPaket, koRela), slut: make(chan struct{}),
	}
	b.relaer = nyaRelaer(b, wg)
	go b.takt()
	return b
}

// Avsluta stänger allt. Close räcker inte: WireGuard kallar den vid varje omstart.
func (b *Bind) Avsluta() {
	b.stang.Do(func() { close(b.slut); b.relaer.stang(); b.Close() })
}

func (b *Bind) Open(port uint16) ([]conn.ReceiveFunc, uint16, error) {
	fns, p, err := b.std.Open(port)
	if err != nil && port != 0 {
		fns, p, err = b.std.Open(0)
	}
	if err != nil {
		return nil, 0, err
	}
	b.mu.Lock()
	b.port, b.oppen, b.stangd, b.senStun = p, true, make(chan struct{}), time.Time{}
	st := b.stangd
	b.mu.Unlock()
	for i, f := range fns {
		fns[i] = b.taEmot(f)
	}
	return append(fns, b.taEmotRela(st)), p, nil
}

func (b *Bind) Close() error {
	b.mu.Lock()
	if b.oppen {
		b.oppen = false
		close(b.stangd)
	}
	b.mu.Unlock()
	return b.std.Close()
}

func (b *Bind) SetMark(m uint32) error { return b.std.SetMark(m) }
func (b *Bind) BatchSize() int         { return b.std.BatchSize() }

// ParseEndpoint får motpartens nyckel, eftersom vägen väljs här.
func (b *Bind) ParseEndpoint(s string) (conn.Endpoint, error) {
	var n delat.Nyckel
	if err := n.UnmarshalText([]byte(s)); err != nil {
		return nil, err
	}
	b.mu.Lock()
	defer b.mu.Unlock()
	if m := b.mot[n]; m != nil {
		return m, nil
	}
	return nil, net.ErrClosed
}

func (b *Bind) Send(bufs [][]byte, ep conn.Endpoint) error {
	m, ok := ep.(*Motpart)
	if !ok {
		return conn.ErrWrongEndpointType
	}
	nu := time.Now().UnixNano()
	if fore := m.skick.Swap(nu); nu-fore > int64(aktivTid) {
		go b.sokVag(m) // vaknar efter en tyst stund
	}
	var l int64
	for _, p := range bufs {
		l += int64(len(p))
	}
	m.ut.Add(l)
	if r := m.direkt(); r != nil {
		err := b.std.Send(bufs, r.ep)
		if err == nil {
			return nil
		}
		if _, gso := err.(conn.ErrUDPGSODisabled); gso {
			return err // skickat ändå, WireGuard loggar det
		}
		m.bast.CompareAndSwap(r, nil)
	}
	for _, p := range bufs {
		b.relaer.skicka(m, p)
	}
	return nil
}

func (b *Bind) taEmot(f conn.ReceiveFunc) conn.ReceiveFunc {
	return func(bufs [][]byte, sizes []int, eps []conn.Endpoint) (int, error) {
		n, err := f(bufs, sizes, eps)
		for i := range n {
			if sizes[i] == 0 {
				continue
			}
			e, ok := eps[i].(*conn.StdNetEndpoint)
			if !ok {
				sizes[i] = 0
				continue
			}
			adr := rak(e.AddrPort)
			p := bufs[i][:sizes[i]]
			if arSok(p) {
				b.hanteraSok(p, adr)
			} else if arStun(p) {
				b.hanteraStun(p)
			} else if m, ok := b.franAdr.Load(adr); ok {
				m := m.(*Motpart)
				m.in.Add(int64(sizes[i]))
				eps[i] = m
				continue
			}
			sizes[i] = 0 // WireGuard hoppar över tomma
		}
		return n, err
	}
}

func (b *Bind) taEmotRela(st chan struct{}) conn.ReceiveFunc {
	return func(bufs [][]byte, sizes []int, eps []conn.Endpoint) (int, error) {
		var p relaPaket
		select {
		case <-st:
			return 0, net.ErrClosed
		case p = <-b.inRela:
		}
		n := 0
		for {
			b.mu.Lock()
			m := b.mot[p.fran]
			b.mu.Unlock()
			if m != nil {
				sizes[n], eps[n] = copy(bufs[n], p.data), m
				m.in.Add(int64(len(p.data)))
				n++
			}
			if n == len(bufs) {
				return n, nil
			}
			select {
			case p = <-b.inRela:
			default:
				return n, nil
			}
		}
	}
}

func rak(a netip.AddrPort) netip.AddrPort { return netip.AddrPortFrom(a.Addr().Unmap(), a.Port()) }

func (b *Bind) skickaRatt(p []byte, a netip.AddrPort) {
	if ep, err := b.std.ParseEndpoint(a.String()); err == nil {
		b.std.Send([][]byte{p}, ep)
	}
}

// --- Motparter ---------------------------------------------------------------

// Satt lägger till eller uppdaterar en motpart. Söknyckeln hör ihop med
// WireGuard-nyckeln och byts aldrig för sig.
func (b *Bind) Satt(d delat.Dator) {
	b.mu.Lock()
	defer b.mu.Unlock()
	m := b.mot[d.WG]
	if m == nil {
		m = &Motpart{wg: d.WG, sok: d.Sok, sedda: map[netip.AddrPort]int64{}}
		pub, priv := [32]byte(d.Sok), [32]byte(b.sokPrivat)
		box.Precompute(&m.delad, &pub, &priv)
		b.mot[d.WG], b.motSok[d.Sok] = m, m
	}
	r := d.Rela
	m.rela.Store(&r)
	if !slices.Equal(m.adr, d.Adr) {
		m.adr = kapa(d.Adr)
		m.senSok, m.sokt = time.Time{}, 0
	}
}

func kapa(a []netip.AddrPort) []netip.AddrPort {
	var ut []netip.AddrPort
	for _, x := range a {
		x = rak(x)
		if x.IsValid() && x.Port() != 0 && !x.Addr().IsLoopback() && !x.Addr().IsMulticast() && !x.Addr().IsUnspecified() &&
			!delat.Nat.Contains(x.Addr()) && !slices.Contains(ut, x) && len(ut) < maxAdr {
			ut = append(ut, x)
		}
	}
	return ut
}

// Bort tar bort en motpart. Därefter kommer inget in från den.
func (b *Bind) Bort(n delat.Nyckel) {
	b.mu.Lock()
	defer b.mu.Unlock()
	m := b.mot[n]
	if m == nil {
		return
	}
	m.borttagen = true
	delete(b.mot, n)
	if b.motSok[m.sok] == m {
		delete(b.motSok, m.sok)
	}
	b.franAdr.Range(func(k, v any) bool {
		if v == m {
			b.franAdr.Delete(k)
		}
		return true
	})
}

// Lage beskriver vägen till en motpart, för tunnelo status.
type Lage struct {
	Direkt string        `json:"direkt,omitempty"`
	Via    string        `json:"via,omitempty"` // reläet som annars används
	RTT    time.Duration `json:"rtt,omitempty"`
	In     int64         `json:"in"`
	Ut     int64         `json:"ut"`
	Aktiv  bool          `json:"aktiv"`
}

func (b *Bind) Lage(n delat.Nyckel) (l Lage) {
	b.mu.Lock()
	m := b.mot[n]
	b.mu.Unlock()
	if m == nil {
		return
	}
	l.In, l.Ut = m.in.Load(), m.ut.Load()
	l.Aktiv = time.Now().UnixNano()-m.skick.Load() < int64(aktivTid)
	if r := m.direkt(); r != nil {
		l.Direkt, l.RTT = r.adr.String(), r.rtt
	}
	l.Via = *m.rela.Load()
	return
}

// SattServrar byter STUN-servrar och reläer.
func (b *Bind) SattServrar(stun []string, relaer []delat.Rela) {
	b.mu.Lock()
	b.stunSrv = stun
	b.senStun = time.Time{}
	b.mu.Unlock()
	b.relaer.satt(relaer)
}

func (b *Bind) SattBiljett(s string)   { b.relaer.sattBiljett(s) }
func (b *Bind) HemRela() string        { return b.relaer.hem() }
func (b *Bind) VidNyttHem(f func())    { b.relaer.nyttHem = f }
func (b *Bind) Egna() []netip.AddrPort { b.mu.Lock(); defer b.mu.Unlock(); return slices.Clone(b.egna) }

// SvarNat är true om routern byter port för varje mottagare. Då går det sällan
// att nå fram direkt till någon annan som har det likadant.
func (b *Bind) SvarNat() bool {
	b.mu.Lock()
	defer b.mu.Unlock()
	var sett netip.AddrPort
	for _, y := range b.yttre {
		if !y.adr.Addr().Is4() || time.Since(y.tid) > 3*stunTakt {
			continue
		}
		if sett.IsValid() && sett != y.adr {
			return true
		}
		sett = y.adr
	}
	return false
}

// --- Sökningen ---------------------------------------------------------------

func (b *Bind) takt() {
	t := time.NewTicker(time.Second)
	defer t.Stop()
	for {
		select {
		case <-b.slut:
			return
		case <-t.C:
		}
		nu := time.Now()
		b.mu.Lock()
		if !b.oppen {
			b.mu.Unlock()
			continue
		}
		for nr, p := range b.pingar {
			if nu.Sub(p.tid) > 5*time.Second {
				delete(b.pingar, nr)
			}
		}
		var sok, pinga []*Motpart
		aktiv := false
		for _, m := range b.mot {
			if nu.UnixNano()-m.skick.Load() > int64(aktivTid) {
				continue
			}
			aktiv = true
			vila := 60 * time.Second
			if m.direkt() == nil {
				vila = ringaIgen
				if m.sokt > 12 {
					vila = 30 * time.Second
				}
			} else if nu.Sub(m.senPing) >= pingTakt {
				pinga = append(pinga, m)
			}
			if nu.Sub(m.senSok) >= vila {
				sok = append(sok, m)
			}
		}
		stunVila := 5 * time.Minute
		if aktiv {
			stunVila = stunTakt
		}
		stun := nu.Sub(b.senStun) >= stunVila
		b.mu.Unlock()
		if g := granssnitt(); g != b.granss {
			if b.granss != "" {
				b.Log("nätverket ändrades, letar vägar på nytt")
				b.nollstall()
			}
			b.granss, stun = g, true
		}
		if stun {
			go b.fragaStun()
		}
		for _, m := range pinga {
			if r := m.bast.Load(); r != nil {
				b.pinga(m, r.adr, nil)
			}
		}
		for _, m := range sok {
			b.sokVag(m)
		}
	}
}

func (b *Bind) nollstall() {
	b.mu.Lock()
	for _, m := range b.mot {
		m.bast.Store(nil)
		m.senSok, m.sokt = time.Time{}, 0
	}
	clear(b.yttre)
	b.mu.Unlock()
	b.relaer.kollaNu()
}

// sokVag pingar motpartens alla adresser och ber den göra samma sak mot oss.
func (b *Bind) sokVag(m *Motpart) {
	b.mu.Lock()
	if m.borttagen || !b.oppen {
		b.mu.Unlock()
		return
	}
	m.senSok = time.Now()
	m.sokt++
	b.mu.Unlock()
	b.pingaAlla(m)
	b.skickaSokRela(m, sokMed{Typ: sokRing, Adr: b.Egna()})
}

func (b *Bind) pingaAlla(m *Motpart) {
	b.mu.Lock()
	kand := slices.Clone(m.adr)
	for a := range m.sedda {
		if !slices.Contains(kand, a) {
			kand = append(kand, a)
		}
	}
	b.mu.Unlock()
	for _, a := range kand {
		b.pinga(m, a, nil)
	}
}

func (b *Bind) pinga(m *Motpart, a netip.AddrPort, svar chan time.Duration) {
	nr := rand.Uint64() | 1
	b.mu.Lock()
	m.senPing = time.Now()
	b.pingar[nr] = vantarPong{m, a, time.Now(), svar}
	b.mu.Unlock()
	p := forsegla(sokMed{Typ: sokPing, Nr: nr}, &b.sokPublik, &m.delad)
	if a.IsValid() {
		b.skickaRatt(p, a)
	} else {
		b.relaer.skicka(m, p)
	}
}

func (b *Bind) skickaSokRela(m *Motpart, s sokMed) {
	b.relaer.skicka(m, forsegla(s, &b.sokPublik, &m.delad))
}

// Ping mäter vägen just nu: direkt om den finns, annars via relä.
func (b *Bind) Ping(n delat.Nyckel, vanta time.Duration) (rtt time.Duration, vag string, ok bool) {
	b.mu.Lock()
	m := b.mot[n]
	b.mu.Unlock()
	if m == nil {
		return
	}
	nu := time.Now().UnixNano()
	if fore := m.skick.Swap(nu); nu-fore > int64(aktivTid) {
		b.sokVag(m)
	}
	c := make(chan time.Duration, 1)
	var a netip.AddrPort
	vag = "relä " + *m.rela.Load()
	if r := m.direkt(); r != nil {
		a, vag = r.adr, r.adr.String()
	}
	b.pinga(m, a, c)
	select {
	case rtt = <-c:
		return rtt, vag, true
	case <-time.After(vanta):
		return 0, vag, false
	}
}

// hanteraSok tar emot ett sökpaket. En ogiltig fran betyder att det kom via relä.
func (b *Bind) hanteraSok(p []byte, fran netip.AddrPort) {
	b.mu.Lock()
	m := b.motSok[sokFran(p)]
	b.mu.Unlock()
	if m == nil {
		return
	}
	s, ok := oppna(p, &m.delad)
	if !ok {
		return
	}
	switch s.Typ {
	case sokPing:
		svar := sokMed{Typ: sokPong, Nr: s.Nr, Sag: fran}
		if !fran.IsValid() {
			b.skickaSokRela(m, svar)
			return
		}
		b.mu.Lock()
		if m.borttagen {
			b.mu.Unlock()
			return
		}
		_, kand := m.sedda[fran]
		if !kand && len(m.sedda) >= maxKand {
			aldst, bast := fran, m.bast.Load()
			for a, t := range m.sedda {
				if bast != nil && a == bast.adr {
					continue // kasta aldrig den väg som används
				}
				if aldst == fran || t < m.sedda[aldst] {
					aldst = a
				}
			}
			delete(m.sedda, aldst)
			if v, _ := b.franAdr.Load(aldst); v == m {
				b.franAdr.Delete(aldst)
			}
		}
		m.sedda[fran] = time.Now().Unix()
		// En annan dators adress tas inte över på en ping. Har den verkligen
		// flyttat visar svaret på vår egen ping det, i vagSvarade.
		agare, tagen := b.franAdr.LoadOrStore(fran, m)
		tagen = tagen && agare != m
		b.mu.Unlock()
		b.skickaRatt(forsegla(svar, &b.sokPublik, &m.delad), fran)
		if tagen || !kand && m.direkt() == nil {
			b.pinga(m, fran, nil) // den vägen in är också en väg ut
		}
	case sokPong:
		b.mu.Lock()
		v, finns := b.pingar[s.Nr]
		if finns && v.m == m && v.adr == fran {
			delete(b.pingar, s.Nr)
		} else {
			finns = false
		}
		b.mu.Unlock()
		if !finns {
			return
		}
		rtt := time.Since(v.tid)
		if v.svar != nil {
			select {
			case v.svar <- rtt:
			default:
			}
		}
		if fran.IsValid() {
			b.vagSvarade(m, fran, rtt)
		}
	case sokRing:
		if fran.IsValid() {
			return
		}
		b.mu.Lock()
		if time.Since(m.senRing) < time.Second {
			b.mu.Unlock()
			return
		}
		m.senRing = time.Now()
		for _, a := range kapa(s.Adr) {
			if !slices.Contains(m.adr, a) && len(m.adr) < 2*maxAdr {
				m.adr = append(m.adr, a)
			}
		}
		b.mu.Unlock()
		b.pingaAlla(m)
	}
}

// varde är hur bra en väg är, lägre är bättre. Hemma går före ute på nätet.
func varde(a netip.AddrPort, rtt time.Duration) time.Duration {
	if a.Addr().IsPrivate() || a.Addr().IsLinkLocalUnicast() {
		return rtt / 2
	}
	return rtt
}

func (b *Bind) vagSvarade(m *Motpart, a netip.AddrPort, rtt time.Duration) {
	nu := time.Now()
	b.mu.Lock()
	defer b.mu.Unlock()
	if m.borttagen {
		return
	}
	b.franAdr.Store(a, m)
	gammal := m.direkt()
	if gammal != nil && gammal.adr != a && varde(a, rtt) > varde(gammal.adr, gammal.rtt)*8/10 {
		return
	}
	ep, err := b.std.ParseEndpoint(a.String())
	if err != nil {
		return
	}
	if gammal != nil && gammal.adr == a {
		rtt = (gammal.rtt*3 + rtt) / 4
	} else {
		b.Log("direkt väg till %.8s…: %s (%s)", m.wg, a, rtt.Round(100*time.Microsecond))
	}
	m.till.Store(nu.Add(tillit).UnixNano())
	m.bast.Store(&rutt{a, ep, rtt})
	m.sokt = 0
}

// --- Våra egna adresser ------------------------------------------------------

func (b *Bind) fragaStun() {
	b.mu.Lock()
	srv := slices.Clone(b.stunSrv)
	b.senStun = time.Now()
	clear(b.stunUte)
	b.mu.Unlock()
	b.raknaAdr()
	for _, s := range srv {
		host, port, err := net.SplitHostPort(s)
		if err != nil {
			continue
		}
		ips, _ := net.LookupIP(host)
		fyra, sex := false, false
		for _, ip := range ips {
			a, ok := netip.AddrFromSlice(ip)
			if a = a.Unmap(); !ok || a.Is4() && fyra || a.Is6() && sex {
				continue
			}
			fyra, sex = fyra || a.Is4(), sex || a.Is6()
			ap, err := netip.ParseAddrPort(net.JoinHostPort(a.String(), port))
			if err != nil {
				continue
			}
			var nr stunNr
			h := delat.NyPrivat()
			copy(nr[:], h[4:])
			b.mu.Lock()
			b.stunUte[nr] = ap.String()
			b.mu.Unlock()
			b.skickaRatt(stunFraga(nr), ap)
		}
	}
}

func (b *Bind) hanteraStun(p []byte) {
	nr, a, ok := stunLas(p)
	if !ok {
		return
	}
	b.mu.Lock()
	srv, finns := b.stunUte[nr]
	if finns {
		delete(b.stunUte, nr)
		b.yttre[srv] = yttreAdr{a, time.Now()}
	}
	b.mu.Unlock()
	if finns {
		b.raknaAdr()
	}
}

func (b *Bind) raknaAdr() {
	lokala := lokalaAdr()
	b.mu.Lock()
	var ut []netip.AddrPort
	for s, y := range b.yttre {
		if time.Since(y.tid) > 11*time.Minute {
			delete(b.yttre, s)
			continue
		}
		ut = append(ut, y.adr)
	}
	for _, a := range lokala {
		ut = append(ut, netip.AddrPortFrom(a, b.port))
	}
	ut = kapa(ut)
	slices.SortFunc(ut, func(x, y netip.AddrPort) int { return x.Compare(y) })
	nya := !slices.Equal(ut, b.egna)
	b.egna = ut
	f := b.NyaAdr
	b.mu.Unlock()
	if nya && f != nil {
		f(ut)
	}
}

var ejEgna = []netip.Prefix{delat.Nat,
	netip.MustParsePrefix("100.64.0.0/10"), netip.MustParsePrefix("fd7a:115c:a1e0::/48")} // andra tunnlar

func lokalaAdr() (ut []netip.Addr) {
	ifs, _ := net.Interfaces()
	for _, i := range ifs {
		if i.Flags&net.FlagUp == 0 || i.Flags&net.FlagLoopback != 0 {
			continue
		}
		as, _ := i.Addrs()
		for _, x := range as {
			n, ok := x.(*net.IPNet)
			if !ok {
				continue
			}
			a, ok := netip.AddrFromSlice(n.IP)
			a = a.Unmap()
			if !ok || a.IsLinkLocalUnicast() || slices.ContainsFunc(ejEgna, func(p netip.Prefix) bool { return p.Contains(a) }) {
				continue
			}
			ut = append(ut, a)
		}
	}
	return
}

// granssnitt är ett fingeravtryck av nätverket, för att märka byte av wifi.
func granssnitt() string {
	s := "-"
	l := lokalaAdr()
	slices.SortFunc(l, netip.Addr.Compare)
	for _, a := range l {
		s += a.String() + ","
	}
	return s
}
