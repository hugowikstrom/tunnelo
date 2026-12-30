// Package klient är programmet på varje dator.
package klient

import (
	"bytes"
	"context"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log"
	"net/http"
	"net/netip"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/coder/websocket"
	"github.com/hugowikstrom/tunnelo/nat/delat"
	"github.com/hugowikstrom/tunnelo/nat/vag"
	"golang.zx2c4.com/wireguard/device"
	"golang.zx2c4.com/wireguard/tun"
)

// Version sätts när programmet byggs.
var Version = "utveckling"

// StandardServer sätts när programmet byggs.
var StandardServer = "https://tunnelo.nattviken.com"

// sparat är det som ligger på disk. Bara systemet får läsa filen.
type sparat struct {
	Server    string       `json:"server"`
	WG        delat.Nyckel `json:"wg"`
	Sok       delat.Nyckel `json:"sok"`
	Hemlighet string       `json:"hemlighet"`
	Med       bool         `json:"med"` // godkänd
	Pa        bool         `json:"pa"`  // ska vara ansluten
}

// Status är svaret till kommandot tunnelo.
type Status struct {
	Lage    string        `json:"lage"` // av, utloggad, vantar, ansluter, uppe
	Lank    string        `json:"lank,omitempty"`
	Fel     string        `json:"fel,omitempty"`
	Konto   string        `json:"konto,omitempty"`
	Server  string        `json:"server"`
	Version string        `json:"version"`
	Jag     *delat.Dator  `json:"jag,omitempty"`
	SvarNat bool          `json:"svar_nat,omitempty"`
	Datorer []DatorStatus `json:"datorer"`
}

type DatorStatus struct {
	delat.Dator
	vag.Lage
}

type Tjanst struct {
	fil string

	mu      sync.Mutex
	s       sparat
	lank    string
	fel     string
	konto   string
	jag     *delat.Dator
	datorer map[int64]delat.Dator
	kopplad bool

	av    context.CancelFunc // stoppar det som kör
	klart chan struct{}
	bind  *vag.Bind
	dev   *device.Device
	tun   string
	andra sync.Mutex // en ändring av läget i taget
	skick chan struct{}
}

func NyTjanst() (*Tjanst, error) {
	kat, err := katalog()
	if err != nil {
		return nil, err
	}
	t := &Tjanst{fil: filepath.Join(kat, "tunnelo.json"), datorer: map[int64]delat.Dator{}, skick: make(chan struct{}, 1)}
	b, err := os.ReadFile(t.fil)
	if err == nil {
		err = json.Unmarshal(b, &t.s)
	}
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return nil, fmt.Errorf("%s: %w", t.fil, err)
	}
	if t.s.WG.Tom() || t.s.Sok.Tom() || t.s.Hemlighet == "" {
		t.nyIdentitet()
	}
	if s := os.Getenv("TUNNELO_SERVER"); s != "" && s != t.s.Server {
		if t.s.Server != "" { // en annan server ska inte få den gamlas hemlighet
			t.nyIdentitet()
		}
		t.s.Server = s
	}
	if t.s.Server == "" {
		t.s.Server = StandardServer
	}
	return t, t.spara()
}

func (t *Tjanst) nyIdentitet() {
	t.s = sparat{Server: t.s.Server, WG: delat.NyPrivat(), Sok: delat.NyPrivat(), Hemlighet: delat.Hemlig()}
}

func (t *Tjanst) spara() error {
	b, _ := json.MarshalIndent(t.s, "", " ")
	ny := t.fil + ".ny"
	if err := os.WriteFile(ny, b, 0600); err != nil {
		return err
	}
	return os.Rename(ny, t.fil)
}

// Kor startar det som ska vara igång och svarar på kommandon tills ctx tar slut.
func (t *Tjanst) Kor(ctx context.Context) error {
	lyss, err := lyssna()
	if err != nil {
		return err
	}
	for _, l := range lyss {
		srv := &http.Server{Handler: t.kommandon(l.Full), ReadHeaderTimeout: 5 * time.Second}
		go srv.Serve(l.Listener)
		defer srv.Close()
	}
	t.mu.Lock()
	start := t.s.Pa && t.s.Med
	t.mu.Unlock()
	if start {
		t.andra.Lock()
		t.starta(t.anslut)
		t.andra.Unlock()
	}
	<-ctx.Done()
	t.andra.Lock()
	defer t.andra.Unlock()
	t.stoppa()
	return nil
}

func (t *Tjanst) starta(f func(context.Context)) {
	t.stoppa()
	ctx, av := context.WithCancel(context.Background())
	k := make(chan struct{})
	t.av, t.klart = av, k
	go func() { defer close(k); f(ctx) }()
}

func (t *Tjanst) stoppa() {
	if t.av != nil {
		t.av()
		<-t.klart
		t.av = nil
	}
}

// lasStatus visar bara länken för den som får ändra. Annars kunde vem som helst
// på datorn hinna före och godkänna den på sitt eget konto.
func (t *Tjanst) lasStatus(full bool) Status {
	t.mu.Lock()
	defer t.mu.Unlock()
	s := Status{Server: t.s.Server, Version: Version, Lank: t.lank, Fel: t.fel, Datorer: []DatorStatus{}}
	switch {
	case t.lank != "":
		s.Lage = "vantar"
		if !full {
			s.Lank = ""
		}
	case !t.s.Med:
		s.Lage = "utloggad"
	case !t.s.Pa:
		s.Lage = "av"
	case t.dev == nil:
		s.Lage = "ansluter"
	default:
		s.Lage = "uppe"
		if !t.kopplad {
			s.Fel = "styrservern svarar inte: " + t.fel
		}
		s.SvarNat = t.bind.SvarNat()
	}
	if t.dev != nil {
		s.Jag, s.Konto = t.jag, t.konto
		for _, d := range t.datorer {
			s.Datorer = append(s.Datorer, DatorStatus{d, t.bind.Lage(d.WG)})
		}
		slices.SortFunc(s.Datorer, func(a, b DatorStatus) int { return strings.Compare(a.Namn, b.Namn) })
	}
	return s
}

func (t *Tjanst) kommandon(full bool) http.Handler {
	m := http.NewServeMux()
	json1 := func(w http.ResponseWriter, v any) { json.NewEncoder(w).Encode(v) }
	m.HandleFunc("GET /status", func(w http.ResponseWriter, r *http.Request) { json1(w, t.lasStatus(full)) })
	m.HandleFunc("GET /ping", func(w http.ResponseWriter, r *http.Request) {
		t.mu.Lock()
		b := t.bind
		n, ok := t.hitta(r.FormValue("namn"))
		t.mu.Unlock()
		if b == nil || !ok {
			http.Error(w, "ingen sådan dator", 404)
			return
		}
		rtt, v, ok := b.Ping(n.WG, 3*time.Second)
		json1(w, map[string]any{"ok": ok, "rtt": rtt, "vag": v, "namn": n.Namn, "ip": n.IP})
	})
	if !full {
		return m
	}
	m.HandleFunc("POST /upp", func(w http.ResponseWriter, r *http.Request) {
		t.andra.Lock()
		defer t.andra.Unlock()
		if err := t.upp(r.FormValue("nyckel"), r.FormValue("namn")); err != nil {
			http.Error(w, err.Error(), 502)
			return
		}
		json1(w, t.lasStatus(true))
	})
	m.HandleFunc("POST /ner", func(w http.ResponseWriter, r *http.Request) {
		t.andra.Lock()
		defer t.andra.Unlock()
		t.stoppa()
		t.mu.Lock()
		t.s.Pa, t.lank, t.fel = false, "", ""
		err := t.spara()
		t.mu.Unlock()
		if err != nil {
			http.Error(w, err.Error(), 500)
			return
		}
		json1(w, t.lasStatus(true))
	})
	return m
}

func (t *Tjanst) hitta(s string) (delat.Dator, bool) {
	s = strings.TrimSuffix(strings.ToLower(s), "."+delat.Doman)
	for _, d := range t.datorer {
		if d.Namn == s || d.IP.String() == s {
			return d, true
		}
	}
	return delat.Dator{}, false
}

func (t *Tjanst) posta(ctx context.Context, vag string, in, ut any) (int, error) {
	b, _ := json.Marshal(in)
	ctx, av := context.WithTimeout(ctx, 40*time.Second)
	defer av()
	r, err := http.NewRequestWithContext(ctx, "POST", t.s.Server+"/api/nat/"+vag, bytes.NewReader(b))
	if err != nil {
		return 0, err
	}
	r.Header.Set("Content-Type", "application/json")
	s, err := http.DefaultClient.Do(r)
	if err != nil {
		return 0, err
	}
	defer s.Body.Close()
	d, _ := io.ReadAll(io.LimitReader(s.Body, 64<<10))
	if json.Unmarshal(d, ut) != nil && s.StatusCode < 400 {
		return s.StatusCode, errors.New("servern svarade inte som väntat")
	}
	return s.StatusCode, nil
}

// upp ansluter, och registrerar datorn först om det behövs.
func (t *Tjanst) upp(nyckel, namn string) error {
	t.mu.Lock()
	med, igang := t.s.Med, t.dev != nil || t.lank != ""
	t.s.Pa = true
	t.fel = ""
	err := t.spara()
	t.mu.Unlock()
	if err != nil {
		return err
	}
	if med {
		if !igang {
			t.starta(t.anslut)
		}
		return nil
	}
	if namn == "" {
		namn, _ = os.Hostname()
	}
	reg := delat.Registrering{Namn: namn, OS: runtime.GOOS, Version: Version, WG: t.s.WG.Publik(), Sok: t.s.Sok.Publik(),
		Hemlighet: t.s.Hemlighet, Nyckel: nyckel}
	var sv delat.RegSvar
	kod, err := t.posta(context.Background(), "registrera", reg, &sv)
	if err != nil {
		return fmt.Errorf("når inte %s: %w", t.s.Server, err)
	}
	if kod != 200 {
		return fmt.Errorf("servern svarade %d: %s", kod, sv.Fel)
	}
	if sv.Klar {
		t.godkand()
		t.starta(t.anslut)
		return nil
	}
	// Servern bestämmer länken, men den ska leda till servern.
	if !strings.HasPrefix(sv.Lank, t.s.Server+"/") && os.Getenv("TUNNELO_SERVER") == "" {
		return errors.New("servern gav en länk någon annanstans")
	}
	t.stoppa() // en tidigare väntan rensar sin länk på vägen ut
	t.mu.Lock()
	t.lank = sv.Lank
	t.mu.Unlock()
	t.starta(t.vanta)
	return nil
}

func (t *Tjanst) godkand() {
	t.mu.Lock()
	defer t.mu.Unlock()
	t.s.Med, t.lank = true, ""
	if err := t.spara(); err != nil {
		log.Print(err)
	}
}

func (t *Tjanst) vanta(ctx context.Context) {
	for ctx.Err() == nil {
		var sv delat.RegSvar
		kod, err := t.posta(ctx, "vanta", map[string]string{"hemlighet": t.s.Hemlighet}, &sv)
		if err == nil && sv.Klar {
			t.godkand()
			t.anslut(ctx)
			return
		}
		if kod == 410 {
			t.mu.Lock()
			t.lank, t.fel = "", "länken har gått ut, kör tunnelo up igen"
			t.mu.Unlock()
			return
		}
		if err != nil || kod != 200 {
			sov(ctx, 3*time.Second)
		}
	}
	t.mu.Lock()
	t.lank = ""
	t.mu.Unlock()
}

func sov(ctx context.Context, d time.Duration) {
	select {
	case <-ctx.Done():
	case <-time.After(d):
	}
}

var errUtloggad = errors.New("datorn är borttagen ur nätet")

// anslut håller kontakten med styrservern. Tunneln lever vidare medan den är
// borta, så datorerna når varandra även om servern startar om.
func (t *Tjanst) anslut(ctx context.Context) {
	defer t.rivTunnel()
	vila := time.Second
	for ctx.Err() == nil {
		start := time.Now()
		err := t.styrning(ctx)
		t.mu.Lock()
		t.kopplad = false
		if ctx.Err() == nil {
			t.fel = err.Error()
		}
		if errors.Is(err, errUtloggad) {
			// Nycklarna är förbrukade: nästa gång blir det en ny dator.
			t.nyIdentitet()
			t.spara()
			t.mu.Unlock()
			log.Print(err)
			return
		}
		t.mu.Unlock()
		if ctx.Err() != nil {
			return
		}
		log.Printf("styrservern: %v", err)
		if time.Since(start) > time.Minute {
			vila = time.Second
		}
		// Spridningen gör att inte alla kommer tillbaka på en gång.
		sov(ctx, vila+time.Duration(time.Now().UnixNano()%int64(vila)))
		vila = min(vila*2, time.Minute)
	}
}

func (t *Tjanst) styrning(ctx context.Context) error {
	dctx, dav := context.WithTimeout(ctx, 20*time.Second)
	ws, svar, err := websocket.Dial(dctx, t.s.Server+"/api/nat/styr", &websocket.DialOptions{
		HTTPHeader: http.Header{"Authorization": {"Bearer " + t.s.Hemlighet}}, CompressionMode: websocket.CompressionDisabled})
	dav()
	if err != nil {
		// Bara styrserverns egen rubrik räknas. En proxy på vägen kan också svara 401.
		if svar != nil && svar.StatusCode == 401 && svar.Header.Get(delat.OkandEnhet) != "" {
			return errUtloggad
		}
		return err
	}
	defer ws.CloseNow()
	ws.SetReadLimit(4 << 20)
	ctx, av := context.WithCancel(ctx)
	defer av()
	fel := make(chan error, 2)
	go func() {
		puls := time.NewTicker(25 * time.Second)
		defer puls.Stop()
		for {
			var err error
			select {
			case <-ctx.Done():
				return
			case <-t.skick:
				t.mu.Lock()
				b := t.bind
				t.mu.Unlock()
				if b == nil {
					continue
				}
				d, _ := json.Marshal(delat.FranDator{Adr: b.Egna(), Rela: b.HemRela(), Version: Version})
				c, cav := context.WithTimeout(ctx, 10*time.Second)
				err = ws.Write(c, websocket.MessageText, d)
				cav()
			case <-puls.C:
				c, cav := context.WithTimeout(ctx, 10*time.Second)
				err = ws.Ping(c)
				cav()
			}
			if err != nil {
				fel <- err
				av()
				return
			}
		}
	}()
	for {
		_, d, err := ws.Read(ctx)
		if err != nil {
			select {
			case e := <-fel:
				return e
			default:
				return err
			}
		}
		var m delat.TillDator
		if err := json.Unmarshal(d, &m); err != nil {
			return err
		}
		if m.Utloggad {
			return errUtloggad
		}
		if err := t.ta(m); err != nil {
			return err
		}
	}
}

func (t *Tjanst) sagTill() {
	select {
	case t.skick <- struct{}{}:
	default:
	}
}

// ta gör det styrservern säger.
func (t *Tjanst) ta(m delat.TillDator) error {
	t.mu.Lock()
	defer t.mu.Unlock()
	if m.Konto != "" {
		t.konto = m.Konto
	}
	if m.Jag != nil {
		if !delat.Nat.Contains(m.Jag.IP) {
			return errors.New("servern gav en ogiltig adress")
		}
		if t.dev != nil && t.jag.IP != m.Jag.IP {
			t.riv()
		}
		t.jag = m.Jag
	}
	if t.dev == nil {
		if t.jag == nil {
			return errors.New("servern sa inte vilka vi är")
		}
		if err := t.bygg(); err != nil {
			return err
		}
	}
	if m.Relaer != nil {
		t.bind.SattServrar(m.Stun, m.Relaer)
	}
	if m.Biljett != "" {
		t.bind.SattBiljett(m.Biljett)
	}
	if m.Hel {
		t.kopplad, t.fel = true, ""
		t.sagTill()
		kvar := map[int64]bool{}
		for _, d := range m.Datorer {
			kvar[d.ID] = true
		}
		for id := range t.datorer {
			if !kvar[id] {
				m.Bort = append(m.Bort, id)
			}
		}
	}
	var c strings.Builder
	for _, id := range m.Bort {
		if d, ok := t.datorer[id]; ok {
			fmt.Fprintf(&c, "public_key=%s\nremove=true\n", hex.EncodeToString(d.WG[:]))
			t.bind.Bort(d.WG)
			delete(t.datorer, id)
		}
	}
	for _, d := range m.Datorer {
		if !delat.Nat.Contains(d.IP) || d.IP == t.jag.IP || d.Namn != delat.RentNamn(d.Namn) || d.WG.Tom() {
			continue
		}
		fore, fanns := t.datorer[d.ID]
		t.bind.Satt(d)
		t.datorer[d.ID] = d
		if !fanns || fore.IP != d.IP {
			fmt.Fprintf(&c, "public_key=%s\nreplace_allowed_ips=true\nallowed_ip=%s/32\nendpoint=%s\n", hex.EncodeToString(d.WG[:]), d.IP, d.WG)
		}
	}
	if c.Len() > 0 {
		if err := t.dev.IpcSet(c.String()); err != nil {
			return err
		}
	}
	if m.Jag != nil || len(m.Bort) > 0 || len(m.Datorer) > 0 {
		namn := map[string]netip.Addr{t.jag.Namn: t.jag.IP}
		for _, d := range t.datorer {
			namn[d.Namn] = d.IP
		}
		if err := skrivHosts(hostsFil(), namn); err != nil {
			log.Printf("namnen: %v", err)
		}
	}
	return nil
}

func (t *Tjanst) bygg() error {
	td, err := tun.CreateTUN(granssnittsnamn, delat.MTU)
	if err != nil {
		return fmt.Errorf("nätverksgränssnittet: %w", err)
	}
	namn, err := td.Name()
	if err == nil {
		err = sattAdress(td, namn, t.jag.IP)
	}
	if err != nil {
		td.Close()
		return fmt.Errorf("nätverksgränssnittet: %w", err)
	}
	b := vag.Ny(t.s.WG.Publik(), t.s.Sok, log.Printf)
	b.NyaAdr = func([]netip.AddrPort) { t.sagTill() }
	b.VidNyttHem(t.sagTill)
	logg := &device.Logger{Verbosef: device.DiscardLogf, Errorf: func(f string, a ...any) { log.Printf("wireguard: "+f, a...) }}
	dev := device.NewDevice(td, b, logg)
	if err = dev.IpcSet(fmt.Sprintf("private_key=%s\nlisten_port=%d\n", hex.EncodeToString(t.s.WG[:]), udpPort())); err == nil {
		err = dev.Up()
	}
	if err != nil {
		dev.Close()
		b.Avsluta()
		return err
	}
	t.bind, t.dev, t.tun = b, dev, namn
	log.Printf("%s är uppe som %s", t.jag.Namn, t.jag.IP)
	return nil
}

func udpPort() int {
	p := 41642
	fmt.Sscan(os.Getenv("TUNNELO_PORT"), &p)
	return p
}

func (t *Tjanst) riv() {
	if t.dev == nil {
		return
	}
	t.dev.Close()
	t.bind.Avsluta()
	t.dev, t.bind = nil, nil
	clear(t.datorer)
	if err := skrivHosts(hostsFil(), nil); err != nil {
		log.Printf("namnen: %v", err)
	}
}

func (t *Tjanst) rivTunnel() {
	t.mu.Lock()
	defer t.mu.Unlock()
	t.riv()
	t.jag, t.kopplad = nil, false
}
