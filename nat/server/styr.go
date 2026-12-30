package server

import (
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"crypto/subtle"
	"encoding/json"
	"errors"
	"log"
	"net"
	"net/http"
	"strings"
	"sync"
	"time"

	"github.com/coder/websocket"
	"github.com/hugowikstrom/tunnelo/nat/delat"
	"golang.org/x/time/rate"
)

const (
	biljettTid  = time.Hour
	kodTid      = 10 * time.Minute
	maxVantande = 5000
	samlaTid    = 100 * time.Millisecond
)

// Styr är styrservern. Den vet vilka datorer som hör ihop och var de finns,
// men ser varken trafiken eller någon privat nyckel.
type Styr struct {
	L      *Lager
	Sign   ed25519.PrivateKey
	Adress string // https://tunnelo.nattviken.com
	Relaer []delat.Rela
	Stun   []string
	Intern string // nyckeln webbappen visar upp

	mu      sync.Mutex
	nat     map[int64]map[int64]*ansluten // nät -> enhet -> anslutning
	vantar  map[string]*vantande          // kod ->
	vantarH map[string]*vantande          // hemlighet ->
	takt    map[string]*taktRad
}

type vantande struct {
	reg  delat.Registrering
	kod  string
	ip   string
	ut   time.Time
	klar chan struct{}
}

type taktRad struct {
	l    *rate.Limiter
	sedd time.Time
}

// ansluten är en dators öppna förbindelse. Det som ändrats samlas i smuts, så
// att en långsam dator bara får det senaste i stället för en växande kö.
type ansluten struct {
	d      delat.Dator
	smuts  map[int64]bool
	jag    bool
	vack   chan struct{}
	stang  context.CancelCauseFunc
	utlogg bool
}

func (a *ansluten) vacka() {
	select {
	case a.vack <- struct{}{}:
	default:
	}
}

func NyStyr(l *Lager) (*Styr, error) {
	k, err := l.Signernyckel()
	if err != nil {
		return nil, err
	}
	s := &Styr{L: l, Sign: k, nat: map[int64]map[int64]*ansluten{}, vantar: map[string]*vantande{},
		vantarH: map[string]*vantande{}, takt: map[string]*taktRad{}}
	go func() {
		for range time.Tick(time.Minute) {
			s.stada()
		}
	}()
	return s, nil
}

func (s *Styr) stada() {
	s.mu.Lock()
	defer s.mu.Unlock()
	nu := time.Now()
	for k, v := range s.vantar {
		if nu.After(v.ut) {
			delete(s.vantar, k)
		}
	}
	for k, v := range s.vantarH {
		if nu.After(v.ut) {
			delete(s.vantarH, k)
		}
	}
	for k, t := range s.takt {
		if nu.Sub(t.sedd) > 10*time.Minute {
			delete(s.takt, k)
		}
	}
}

// KlientIP är sista ledet i X-Forwarded-For, det som Caddy själv lagt till.
func KlientIP(r *http.Request) string {
	h, _, _ := net.SplitHostPort(r.RemoteAddr)
	if ip := net.ParseIP(h); ip != nil && ip.IsLoopback() {
		if x := r.Header.Values("X-Forwarded-For"); len(x) > 0 {
			d := strings.Split(x[len(x)-1], ",")
			return strings.TrimSpace(d[len(d)-1])
		}
	}
	return h
}

func (s *Styr) far(nyckel string, perSek float64, skur int) bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	t := s.takt[nyckel]
	if t == nil {
		if len(s.takt) > 100000 {
			return false
		}
		t = &taktRad{l: rate.NewLimiter(rate.Limit(perSek), skur)}
		s.takt[nyckel] = t
	}
	t.sedd = time.Now()
	return t.l.Allow()
}

func svara(w http.ResponseWriter, kod int, v any) {
	w.Header().Set("Content-Type", "application/json")
	w.Header().Set("Cache-Control", "no-store")
	w.WriteHeader(kod)
	json.NewEncoder(w).Encode(v)
}

func fel(w http.ResponseWriter, kod int, t string) { svara(w, kod, map[string]string{"fel": t}) }

// Publik är det Caddy släpper fram till, under /api/nat/.
func (s *Styr) Publik() http.Handler {
	m := http.NewServeMux()
	m.HandleFunc("POST /api/nat/registrera", s.registrera)
	m.HandleFunc("POST /api/nat/vanta", s.vanta)
	m.HandleFunc("GET /api/nat/styr", s.styr)
	return m
}

// Bokstäver och siffror som inte går att blanda ihop.
const kodTecken = "BCDFGHJKLMNPQRSTVWXZ23456789"

func nyKod() string {
	b := make([]byte, 0, 9)
	for len(b) < 9 {
		if len(b) == 4 {
			b = append(b, '-')
		}
		var x [1]byte
		rand.Read(x[:])
		if int(x[0]) < 256/len(kodTecken)*len(kodTecken) {
			b = append(b, kodTecken[int(x[0])%len(kodTecken)])
		}
	}
	return string(b)
}

func (s *Styr) registrera(w http.ResponseWriter, r *http.Request) {
	ip := KlientIP(r)
	if !s.far("reg:"+ip, 0.2, 20) {
		fel(w, 429, "för många försök, vänta en stund")
		return
	}
	var reg delat.Registrering
	if json.NewDecoder(http.MaxBytesReader(w, r.Body, 4096)).Decode(&reg) != nil || reg.WG.Tom() || reg.Sok.Tom() || len(reg.Hemlighet) != 43 {
		fel(w, 400, "ogiltig registrering")
		return
	}
	reg.Namn = delat.RentNamn(reg.Namn)
	if rr, _, err := s.L.MedHemlighet(reg.Hemlighet); err == nil && rr.WG == reg.WG {
		svara(w, 200, delat.RegSvar{Klar: true})
		return
	}
	if reg.Nyckel != "" {
		nat, d, err := s.L.MedNyckel(reg.Nyckel, reg)
		if err != nil {
			t := "nyckeln gäller inte, skapa en ny"
			if errors.Is(err, errFullt) {
				t = err.Error()
			}
			fel(w, 403, t)
			return
		}
		log.Printf("ny enhet %d i nät %d med engångsnyckel från %s", d.ID, nat, ip)
		s.andrad(nat, d.ID)
		svara(w, 200, delat.RegSvar{Klar: true})
		return
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	v := s.vantarH[reg.Hemlighet]
	if v == nil || time.Now().After(v.ut) || v.reg.WG != reg.WG {
		if len(s.vantar) >= maxVantande {
			fel(w, 503, "för många väntar just nu, försök om en stund")
			return
		}
		if v != nil {
			delete(s.vantar, v.kod)
		}
		v = &vantande{reg: reg, kod: nyKod(), ip: ip, ut: time.Now().Add(kodTid), klar: make(chan struct{})}
		s.vantar[v.kod], s.vantarH[reg.Hemlighet] = v, v
	}
	svara(w, 200, delat.RegSvar{Kod: v.kod, Lank: s.Adress + "/nat/anslut/" + v.kod})
}

// vanta svarar när någon godkänt datorn, eller efter 25 s.
func (s *Styr) vanta(w http.ResponseWriter, r *http.Request) {
	if !s.far("vanta:"+KlientIP(r), 1, 60) {
		fel(w, 429, "för många försök")
		return
	}
	var f struct{ Hemlighet string }
	json.NewDecoder(http.MaxBytesReader(w, r.Body, 1024)).Decode(&f)
	s.mu.Lock()
	v := s.vantarH[f.Hemlighet]
	s.mu.Unlock()
	if v != nil {
		select {
		case <-v.klar:
		case <-time.After(25 * time.Second):
		case <-r.Context().Done():
			return
		}
	}
	_, _, err := s.L.MedHemlighet(f.Hemlighet)
	if err != nil && !errors.Is(err, errFinnsInte) {
		fel(w, 500, "databasfel")
		return
	}
	if err != nil && v == nil {
		fel(w, 410, "koden har gått ut")
		return
	}
	svara(w, 200, delat.RegSvar{Klar: err == nil})
}

func bararen(r *http.Request) string {
	t, _ := strings.CutPrefix(r.Header.Get("Authorization"), "Bearer ")
	return t
}

var errErsatt = errors.New("ansluten på nytt")
var errBorttagen = errors.New("borttagen")

func (s *Styr) styr(w http.ResponseWriter, r *http.Request) {
	ip := KlientIP(r)
	if !s.far("styr:"+ip, 5, 300) {
		fel(w, 429, "för många försök")
		return
	}
	rr, konto, err := s.L.MedHemlighet(bararen(r))
	if err != nil {
		if errors.Is(err, errFinnsInte) {
			w.Header().Set(delat.OkandEnhet, "1")
			fel(w, 401, "okänd enhet")
		} else {
			fel(w, 500, "databasfel")
		}
		return
	}
	ws, err := websocket.Accept(w, r, &websocket.AcceptOptions{CompressionMode: websocket.CompressionDisabled})
	if err != nil {
		return
	}
	defer ws.CloseNow()
	ws.SetReadLimit(16 << 10)
	ctx, av := context.WithCancelCause(r.Context())
	defer av(nil)
	a := &ansluten{d: rr.Dator, smuts: map[int64]bool{}, vack: make(chan struct{}, 1), stang: av}
	a.d.Uppe = true
	s.mu.Lock()
	if s.nat[rr.nat] == nil {
		s.nat[rr.nat] = map[int64]*ansluten{}
	}
	if g := s.nat[rr.nat][rr.ID]; g != nil {
		g.stang(errErsatt)
	}
	s.nat[rr.nat][rr.ID] = a
	s.mu.Unlock()
	// Ta bort enheten kan ha hunnit emellan uppslaget och registreringen.
	if _, _, err := s.L.MedHemlighet(bararen(r)); err != nil {
		av(errBorttagen)
	}
	s.L.Sedd(rr.ID, "")
	s.andrad(rr.nat, rr.ID)
	defer func() {
		s.mu.Lock()
		kvar := s.nat[rr.nat][rr.ID] == a
		if kvar {
			delete(s.nat[rr.nat], rr.ID)
			if len(s.nat[rr.nat]) == 0 {
				delete(s.nat, rr.nat)
			}
		}
		s.mu.Unlock()
		if kvar {
			s.L.Sedd(rr.ID, "")
			s.andrad(rr.nat, rr.ID)
		}
	}()
	go func() { av(s.skrivare(ctx, ws, a, rr.nat, konto)) }()
	go func() {
		for {
			select {
			case <-ctx.Done():
				return
			case <-time.After(30 * time.Second):
			}
			p, pav := context.WithTimeout(ctx, 15*time.Second)
			err := ws.Ping(p)
			pav()
			if err != nil {
				av(err)
				return
			}
		}
	}()
	lim := rate.NewLimiter(2, 20)
	version := a.d.Version
	for {
		_, d, err := ws.Read(ctx)
		if err != nil {
			return
		}
		if lim.Wait(ctx) != nil {
			return
		}
		var f delat.FranDator
		if json.Unmarshal(d, &f) != nil || len(f.Adr) > 32 || len(f.Rela) > 40 {
			return
		}
		s.mu.Lock()
		a.d.Adr = f.Adr
		if s.harRela(f.Rela) {
			a.d.Rela = f.Rela
		}
		if v := kort(f.Version); v != "" {
			a.d.Version = v
		}
		ny := a.d.Version
		s.mu.Unlock()
		if ny != version {
			version = ny
			s.L.Sedd(rr.ID, ny)
		}
		s.andrad(rr.nat, rr.ID)
	}
}

func (s *Styr) harRela(id string) bool {
	for _, r := range s.Relaer {
		if r.ID == id {
			return true
		}
	}
	return false
}

// andrad talar om för alla andra i nätet att enheten ändrats.
func (s *Styr) andrad(nat, id int64) {
	s.mu.Lock()
	defer s.mu.Unlock()
	for i, a := range s.nat[nat] {
		if i != id {
			a.smuts[id] = true
			a.vacka()
		}
	}
}

func (s *Styr) skrivare(ctx context.Context, ws *websocket.Conn, a *ansluten, nat int64, konto string) error {
	send := func(m delat.TillDator) error {
		b, _ := json.Marshal(m)
		c, av := context.WithTimeout(ctx, 15*time.Second)
		defer av()
		return ws.Write(c, websocket.MessageText, b)
	}
	// Töm först: det som ändras under tiden hamnar i nästa omgång.
	s.mu.Lock()
	clear(a.smuts)
	s.mu.Unlock()
	alla, err := s.L.INat(nat)
	if err != nil {
		return err
	}
	m := delat.TillDator{Konto: konto, Hel: true, Relaer: s.Relaer, Stun: s.Stun, Biljett: s.biljett(a.d.WG, nat)}
	for _, r := range alla {
		if r.ID == a.d.ID {
			j := r.Dator
			m.Jag = &j
		} else {
			m.Datorer = append(m.Datorer, s.levande(nat, r.Dator))
		}
	}
	if err := send(m); err != nil {
		return err
	}
	ny := time.NewTicker(biljettTid / 2)
	defer ny.Stop()
	for {
		m := delat.TillDator{}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-ny.C:
			m.Biljett = s.biljett(a.d.WG, nat)
		case <-a.vack:
			// Vänta lite, så att många ändringar på en gång blir ett meddelande.
			select {
			case <-ctx.Done():
				return ctx.Err()
			case <-time.After(samlaTid):
			}
			s.mu.Lock()
			smuts, jag, ut := a.smuts, a.jag, a.utlogg
			a.smuts, a.jag = map[int64]bool{}, false
			s.mu.Unlock()
			if ut {
				send(delat.TillDator{Utloggad: true})
				ws.Close(websocket.StatusPolicyViolation, "borttagen")
				return errBorttagen
			}
			if len(smuts) == 0 && !jag {
				continue
			}
			finns := map[int64]delat.Dator{}
			if len(smuts) > 8 || jag {
				alla, err := s.L.INat(nat)
				if err != nil {
					return err
				}
				for _, r := range alla {
					finns[r.ID] = r.Dator
				}
			} else {
				for id := range smuts {
					r, err := skanna(s.L.db.QueryRow(`SELECT `+falt+` FROM enhet WHERE id=? AND nat=?`, id, nat).Scan)
					if err == nil {
						finns[id] = r.Dator
					}
				}
			}
			for id := range smuts {
				if d, ok := finns[id]; ok {
					m.Datorer = append(m.Datorer, s.levande(nat, d))
				} else {
					m.Bort = append(m.Bort, id)
				}
			}
			if d, ok := finns[a.d.ID]; ok && jag {
				m.Jag = &d
			}
		}
		if err := send(m); err != nil {
			return err
		}
	}
}

// levande fyller i det som bara finns i minnet.
func (s *Styr) levande(nat int64, d delat.Dator) delat.Dator {
	s.mu.Lock()
	defer s.mu.Unlock()
	if a := s.nat[nat][d.ID]; a != nil {
		d.Uppe, d.Adr, d.Rela, d.Version = true, a.d.Adr, a.d.Rela, a.d.Version
	}
	return d
}

func (s *Styr) biljett(wg delat.Nyckel, nat int64) string {
	return delat.Biljett{WG: wg, Nat: nat, Ut: time.Now().Add(biljettTid).Unix()}.Signera(s.Sign)
}

// --- Det webbappen använder ---------------------------------------------------

type enhetSvar struct {
	delat.Dator
	Skapad int64 `json:"skapad"`
	Sedd   int64 `json:"sedd"`
}

// InternHTTP är för webbappen, på en egen port som aldrig nås utifrån.
func (s *Styr) InternHTTP() http.Handler {
	m := http.NewServeMux()
	// Alla får konto ur frågan. Webbappen har redan kontrollerat inloggningen.
	med := func(f func(w http.ResponseWriter, r *http.Request, konto string)) http.HandlerFunc {
		return func(w http.ResponseWriter, r *http.Request) {
			if s.Intern == "" || subtle.ConstantTimeCompare([]byte(bararen(r)), []byte(s.Intern)) != 1 {
				fel(w, 403, "nej")
				return
			}
			k := strings.ToLower(strings.TrimSpace(r.FormValue("konto")))
			if k == "" {
				fel(w, 400, "konto saknas")
				return
			}
			f(w, r, k)
		}
	}
	m.HandleFunc("GET /enheter", med(func(w http.ResponseWriter, r *http.Request, konto string) {
		ut := []enhetSvar{}
		if nat, err := s.L.NatID(konto); err == nil {
			alla, err := s.L.INat(nat)
			if err != nil {
				fel(w, 500, "databasfel")
				return
			}
			for _, x := range alla {
				ut = append(ut, enhetSvar{s.levande(nat, x.Dator), x.Skapad, x.Sedd})
			}
		}
		svara(w, 200, ut)
	}))
	m.HandleFunc("GET /vantar", med(func(w http.ResponseWriter, r *http.Request, _ string) {
		s.mu.Lock()
		v := s.vantar[strings.ToUpper(r.FormValue("kod"))]
		s.mu.Unlock()
		if v == nil || time.Now().After(v.ut) {
			fel(w, 404, "koden finns inte")
			return
		}
		svara(w, 200, map[string]any{"namn": v.reg.Namn, "os": kort(v.reg.OS), "ip": v.ip, "kod": v.kod})
	}))
	m.HandleFunc("POST /godkann", med(func(w http.ResponseWriter, r *http.Request, konto string) {
		s.mu.Lock()
		v := s.vantar[strings.ToUpper(r.FormValue("kod"))]
		if v != nil {
			delete(s.vantar, v.kod) // en kod kan bara godkännas en gång
		}
		s.mu.Unlock()
		if v == nil || time.Now().After(v.ut) {
			fel(w, 404, "koden finns inte")
			return
		}
		nat, d, err := s.L.LaggTill(konto, v.reg)
		close(v.klar)
		// Först nu, annars kan datorn hinna fråga emellan och tro att koden gått ut.
		s.mu.Lock()
		if s.vantarH[v.reg.Hemlighet] == v {
			delete(s.vantarH, v.reg.Hemlighet)
		}
		s.mu.Unlock()
		if err != nil {
			t := "det gick inte att lägga till datorn"
			if errors.Is(err, errFullt) {
				t = err.Error()
			}
			log.Printf("godkann: %v", err)
			fel(w, 409, t)
			return
		}
		log.Printf("ny enhet %d i nät %d från %s", d.ID, nat, v.ip)
		s.andrad(nat, d.ID)
		svara(w, 200, d)
	}))
	m.HandleFunc("POST /nyckel", med(func(w http.ResponseWriter, r *http.Request, konto string) {
		n, err := s.L.NyNyckel(konto, time.Hour)
		if err != nil {
			fel(w, 409, err.Error())
			return
		}
		svara(w, 200, map[string]string{"nyckel": n})
	}))
	enhet := func(f func(nat, id int64, r *http.Request) error) http.HandlerFunc {
		return med(func(w http.ResponseWriter, r *http.Request, konto string) {
			nat, err := s.L.NatID(konto)
			var id int64
			if err == nil {
				err = json.Unmarshal([]byte(r.FormValue("id")), &id)
			}
			if err == nil {
				err = f(nat, id, r)
			}
			switch {
			case errors.Is(err, errFinnsInte):
				fel(w, 404, "enheten finns inte")
			case err != nil:
				fel(w, 409, "namnet är upptaget eller ogiltigt")
			default:
				svara(w, 200, map[string]bool{"ok": true})
			}
		})
	}
	m.HandleFunc("POST /byt", enhet(func(nat, id int64, r *http.Request) error {
		if err := s.L.Byt(nat, id, delat.RentNamn(r.FormValue("namn"))); err != nil {
			return err
		}
		s.mu.Lock()
		if a := s.nat[nat][id]; a != nil {
			a.jag = true
			a.vacka()
		}
		s.mu.Unlock()
		s.andrad(nat, id)
		return nil
	}))
	m.HandleFunc("POST /bort", enhet(func(nat, id int64, _ *http.Request) error {
		if err := s.L.Bort(nat, id); err != nil {
			return err
		}
		s.kasta(nat, id)
		s.andrad(nat, id)
		return nil
	}))
	m.HandleFunc("POST /bort-konto", med(func(w http.ResponseWriter, r *http.Request, konto string) {
		if nat, err := s.L.NatID(konto); err == nil {
			if err := s.L.BortKonto(nat); err != nil {
				fel(w, 500, "databasfel")
				return
			}
			s.kasta(nat, 0)
		}
		svara(w, 200, map[string]bool{"ok": true})
	}))
	return m
}

// kasta kopplar ner en borttagen enhet, eller alla i nätet om id är 0.
func (s *Styr) kasta(nat, id int64) {
	s.mu.Lock()
	defer s.mu.Unlock()
	for i, a := range s.nat[nat] {
		if id == 0 || i == id {
			a.utlogg = true
			a.vacka()
		}
	}
}
