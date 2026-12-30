package vag

import (
	"context"
	"net/http"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/coder/websocket"
	"github.com/hugowikstrom/tunnelo/nat/delat"
)

// relaer håller förbindelserna. Varje dator har ett hemrelä, det närmaste, där
// den alltid finns. Den som vill nå den ansluter till det reläet.
type relaer struct {
	b  *Bind
	wg delat.Nyckel

	mu      sync.Mutex
	lista   []delat.Rela
	biljett string
	hemID   string
	kon     map[string]*relaKon
	valjer  bool
	nyttHem func()
	stangt  bool
}

type relaKon struct {
	id, url string
	ut      chan []byte
	anvand  time.Time
	av      context.CancelFunc
	vack    chan struct{}
	ws      atomic.Pointer[websocket.Conn]
}

func (k *relaKon) vacka() {
	select {
	case k.vack <- struct{}{}:
	default:
	}
}

func nyaRelaer(b *Bind, wg delat.Nyckel) *relaer {
	r := &relaer{b: b, wg: wg, kon: map[string]*relaKon{}}
	go func() {
		t := time.NewTicker(time.Minute)
		defer t.Stop()
		for i := 1; ; i++ {
			select {
			case <-b.slut:
				return
			case <-t.C:
				r.stada()
				if i%10 == 0 {
					r.valjHem()
				}
			}
		}
	}()
	return r
}

func (r *relaer) stang() {
	r.mu.Lock()
	defer r.mu.Unlock()
	r.stangt = true
	for _, k := range r.kon {
		k.av()
	}
	clear(r.kon)
}

func (r *relaer) hem() string { r.mu.Lock(); defer r.mu.Unlock(); return r.hemID }

func (r *relaer) sattBiljett(s string) {
	r.mu.Lock()
	forsta := r.biljett == ""
	r.biljett = s
	for _, k := range r.kon {
		if ws := k.ws.Load(); ws != nil {
			go func() { // förläng förbindelsen i stället för att den bryts när den gamla går ut
				c, av := context.WithTimeout(context.Background(), 10*time.Second)
				defer av()
				ws.Write(c, websocket.MessageText, []byte(s))
			}()
		} else {
			k.vacka()
		}
	}
	r.mu.Unlock()
	if forsta {
		go r.valjHem()
	}
}

func (r *relaer) satt(l []delat.Rela) {
	r.mu.Lock()
	r.lista = l
	for id, k := range r.kon {
		if u := r.url(id); u != k.url {
			k.av()
			delete(r.kon, id)
		}
	}
	r.mu.Unlock()
	go r.valjHem()
}

func (r *relaer) url(id string) string {
	for _, x := range r.lista {
		if x.ID == id {
			return x.URL
		}
	}
	return ""
}

// kollaNu väcker alla förbindelser efter ett nätbyte.
func (r *relaer) kollaNu() {
	r.mu.Lock()
	for _, k := range r.kon {
		k.vacka()
	}
	r.mu.Unlock()
	go r.valjHem()
}

func (r *relaer) stada() {
	r.mu.Lock()
	defer r.mu.Unlock()
	for id, k := range r.kon {
		if id != r.hemID && time.Since(k.anvand) > 5*time.Minute {
			k.av()
			delete(r.kon, id)
		}
	}
}

// valjHem mäter alla reläer. Det nuvarande behålls om inget är klart bättre.
func (r *relaer) valjHem() {
	r.mu.Lock()
	if r.valjer || r.biljett == "" || len(r.lista) == 0 || r.stangt {
		r.mu.Unlock()
		return
	}
	r.valjer = true
	lista, nu := r.lista, r.hemID
	r.mu.Unlock()

	bast, tid := lista[0].ID, time.Hour
	if len(lista) > 1 {
		type svar struct {
			id string
			t  time.Duration
		}
		c := make(chan svar, len(lista))
		for _, x := range lista {
			go func() { c <- svar{x.ID, matRela(x.URL)} }()
		}
		var nuTid = time.Hour
		for range lista {
			s := <-c
			if s.id == nu {
				nuTid = s.t
			}
			if s.t < tid {
				bast, tid = s.id, s.t
			}
		}
		if nuTid < time.Hour && nuTid < tid*13/10+5*time.Millisecond {
			bast = nu
		}
	}
	r.mu.Lock()
	r.valjer = false
	andrat := bast != r.hemID
	r.hemID = bast
	r.kontakt(bast)
	f := r.nyttHem
	r.mu.Unlock()
	if andrat && f != nil {
		f()
	}
}

func matRela(url string) time.Duration {
	k := http.Client{Timeout: 3 * time.Second, Transport: &http.Transport{Proxy: http.ProxyFromEnvironment}}
	defer k.CloseIdleConnections()
	bast := time.Hour
	for i := range 3 {
		t := time.Now()
		s, err := k.Get(strings.TrimSuffix(url, "/") + "/api/nat/rela/ping")
		if err != nil {
			return time.Hour
		}
		s.Body.Close()
		if d := time.Since(t); i > 0 && s.StatusCode < 300 && d < bast { // den första betalar för TLS
			bast = d
		}
	}
	return bast
}

// kontakt ger förbindelsen till ett relä. Anropas med r.mu låst.
func (r *relaer) kontakt(id string) *relaKon {
	if k := r.kon[id]; k != nil {
		k.anvand = time.Now()
		return k
	}
	u := r.url(id)
	if u == "" || r.stangt {
		return nil
	}
	ctx, av := context.WithCancel(context.Background())
	k := &relaKon{id: id, url: u, ut: make(chan []byte, koRela), av: av, anvand: time.Now(), vack: make(chan struct{}, 1)}
	r.kon[id] = k
	go r.kor(ctx, k)
	return k
}

// skicka lägger ett paket i kön. Är den full kastas paketet, precis som på en
// riktig lina, och då saktar avsändarens TCP ner.
func (r *relaer) skicka(m *Motpart, p []byte) {
	if len(p) > delat.PaketMax {
		return
	}
	id := *m.rela.Load()
	r.mu.Lock()
	if id == "" {
		id = r.hemID
	}
	k := r.kontakt(id)
	r.mu.Unlock()
	if k == nil {
		return
	}
	select {
	case k.ut <- delat.LaggPaket(make([]byte, 0, len(p)+34), m.wg, p):
	default:
	}
}

func (r *relaer) kor(ctx context.Context, k *relaKon) {
	vila := 500 * time.Millisecond
	for ctx.Err() == nil {
		start := time.Now()
		err := r.enGang(ctx, k)
		if ctx.Err() != nil {
			return
		}
		r.b.Log("reläet %s: %v", k.id, err)
		if time.Since(start) > 30*time.Second {
			vila = 500 * time.Millisecond
		}
		select {
		case <-ctx.Done():
			return
		case <-k.vack:
		case <-time.After(vila):
		}
		vila = min(vila*2, 30*time.Second)
	}
}

func (r *relaer) enGang(ctx context.Context, k *relaKon) error {
	r.mu.Lock()
	b := r.biljett
	r.mu.Unlock()
	uctx, uav := context.WithTimeout(ctx, 15*time.Second)
	ws, _, err := websocket.Dial(uctx, strings.TrimSuffix(k.url, "/")+"/api/nat/rela", &websocket.DialOptions{
		HTTPHeader: http.Header{"Authorization": {"Bearer " + b}}, CompressionMode: websocket.CompressionDisabled})
	uav()
	if err != nil {
		return err
	}
	defer ws.CloseNow()
	k.ws.Store(ws)
	defer k.ws.Store(nil)
	ws.SetReadLimit(delat.BuntMax + 4096)
	ctx, av := context.WithCancelCause(ctx)
	defer av(nil)
	go func() { av(skriv(ctx, ws, k.ut)) }()
	go func() {
		t := time.NewTicker(20 * time.Second)
		defer t.Stop()
		for {
			select {
			case <-ctx.Done():
				return
			case <-k.vack:
			case <-t.C:
			}
			p, pav := context.WithTimeout(ctx, 8*time.Second)
			err := ws.Ping(p)
			pav()
			if err != nil {
				av(err)
				return
			}
		}
	}()
	for {
		_, d, err := ws.Read(ctx)
		if err != nil {
			if c := context.Cause(ctx); c != nil {
				return c
			}
			return err
		}
		delat.DelaPaket(d, func(n delat.Nyckel, p []byte) {
			if arSok(p) {
				r.b.mu.Lock()
				m := r.b.mot[n]
				r.b.mu.Unlock()
				if m != nil && sokFran(p) == m.sok {
					r.b.hanteraSok(p, ingen)
				}
				return
			}
			select {
			case r.b.inRela <- relaPaket{n, p}:
			default:
			}
		})
	}
}

// skriv samlar det som ligger i kön till ett meddelande.
func skriv(ctx context.Context, ws *websocket.Conn, ko <-chan []byte) error {
	b := make([]byte, 0, delat.BuntMax)
	for {
		select {
		case <-ctx.Done():
			return ctx.Err()
		case p := <-ko:
			b = append(b[:0], p...)
		}
	samla:
		for len(b) < delat.BuntMax-delat.PaketMax-34 {
			select {
			case p := <-ko:
				b = append(b, p...)
			default:
				break samla
			}
		}
		s, av := context.WithTimeout(ctx, 15*time.Second)
		err := ws.Write(s, websocket.MessageBinary, b)
		av()
		if err != nil {
			return err
		}
	}
}
