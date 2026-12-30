// last ansluter många låtsasdatorer till en tunnelo-nat och mäter.
//
//	last -intern NYCKELFIL -n 5000 -per 10
package main

import (
	"context"
	"encoding/json"
	"flag"
	"fmt"
	"io"
	"net/http"
	"net/netip"
	"net/url"
	"os"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/coder/websocket"
	"github.com/hugowikstrom/tunnelo/nat/delat"
)

func main() {
	bas := flag.String("server", "http://127.0.0.1:18256", "")
	intern := flag.String("internt", "http://127.0.0.1:18257", "")
	nf := flag.String("intern", "", "")
	n := flag.Int("n", 5000, "")
	per := flag.Int("per", 10, "datorer per konto")
	flag.Parse()
	b, _ := os.ReadFile(*nf)
	nyckel := strings.TrimSpace(string(b))
	http.DefaultTransport.(*http.Transport).MaxIdleConnsPerHost = 100
	ctx := context.Background()

	fragaIntern := func(vag string, v url.Values) (ut map[string]any) {
		r, _ := http.NewRequest("POST", *intern+"/"+vag, strings.NewReader(v.Encode()))
		r.Header.Set("Authorization", "Bearer "+nyckel)
		r.Header.Set("Content-Type", "application/x-www-form-urlencoded")
		s, err := http.DefaultClient.Do(r)
		if err != nil {
			panic(err)
		}
		defer s.Body.Close()
		json.NewDecoder(s.Body).Decode(&ut)
		return
	}
	var fel atomic.Int64
	hem := make([]string, *n)
	wg := make([]delat.Nyckel, *n)
	var vg sync.WaitGroup
	parallellt := func(antal int, f func(i int)) time.Duration {
		t := time.Now()
		spar := make(chan struct{}, antal)
		for i := range *n {
			vg.Add(1)
			spar <- struct{}{}
			go func() { defer vg.Done(); defer func() { <-spar }(); f(i) }()
		}
		vg.Wait()
		return time.Since(t)
	}
	ip := func(i int) string { return netip.AddrFrom4([4]byte{198, 51, byte(i >> 8), byte(i)}).String() }
	d := parallellt(50, func(i int) {
		k := fragaIntern("nyckel", url.Values{"konto": {fmt.Sprintf("k%d@last", i / *per)}})
		hem[i] = delat.Hemlig()
		wg[i] = delat.NyPrivat().Publik()
		s, _ := k["nyckel"].(string)
		j, _ := json.Marshal(delat.Registrering{Namn: "d", OS: "linux", WG: wg[i], Sok: delat.NyPrivat().Publik(), Hemlighet: hem[i], Nyckel: s})
		r, _ := http.NewRequest("POST", *bas+"/api/nat/registrera", strings.NewReader(string(j)))
		r.Header.Set("X-Forwarded-For", ip(i))
		sv, err := http.DefaultClient.Do(r)
		if err != nil || sv.StatusCode != 200 {
			fel.Add(1)
			return
		}
		io.Copy(io.Discard, sv.Body)
		sv.Body.Close()
	})
	fmt.Printf("%d datorer registrerade på %.1f s, %d fel\n", *n, d.Seconds(), fel.Load())

	fel.Store(0)
	var med, fram atomic.Int64
	var mu sync.Mutex
	var tider []time.Duration
	kon := make([]*websocket.Conn, *n)
	rela := make([]*websocket.Conn, *n)
	bil := make([]chan string, *n)
	for i := range bil {
		bil[i] = make(chan string, 1)
	}
	var skickat sync.Map // namn på version -> tid
	d = parallellt(200, func(i int) {
		h := http.Header{"Authorization": {"Bearer " + hem[i]}, "X-Forwarded-For": {ip(i)}}
		w, _, err := websocket.Dial(ctx, *bas+"/api/nat/styr", &websocket.DialOptions{HTTPHeader: h, CompressionMode: websocket.CompressionDisabled})
		if err != nil {
			fel.Add(1)
			return
		}
		w.SetReadLimit(4 << 20)
		kon[i] = w
		go func() {
			for {
				_, b, err := w.Read(ctx)
				if err != nil {
					fel.Add(1)
					return
				}
				med.Add(1)
				var m delat.TillDator
				json.Unmarshal(b, &m)
				if m.Hel {
					bil[i] <- m.Biljett
				}
				for _, x := range m.Datorer {
					if t, ok := skickat.Load(x.Version); ok {
						mu.Lock()
						tider = append(tider, time.Since(t.(time.Time)))
						mu.Unlock()
					}
				}
			}
		}()
		h.Set("Authorization", "Bearer "+<-bil[i])
		r, _, err := websocket.Dial(ctx, *bas+"/api/nat/rela", &websocket.DialOptions{HTTPHeader: h})
		if err != nil {
			fel.Add(1)
			return
		}
		r.SetReadLimit(1 << 20)
		rela[i] = r
		go func() {
			for {
				_, b, err := r.Read(ctx)
				if err != nil {
					return
				}
				delat.DelaPaket(b, func(delat.Nyckel, []byte) { fram.Add(1) })
			}
		}()
	})
	fmt.Printf("alla anslutna till styrserver och relä på %.1f s, %d fel\n", d.Seconds(), fel.Load())
	time.Sleep(2 * time.Second)

	// Var hundrade dator byter nät varje sekund. Hur snart vet de andra?
	med.Store(0)
	for v := range 5 {
		for i := v; i < *n; i += 100 {
			ver := fmt.Sprintf("v%d-%d", v, i)
			skickat.Store(ver, time.Now())
			j, _ := json.Marshal(delat.FranDator{Rela: "hem", Version: ver})
			if kon[i] != nil {
				kon[i].Write(ctx, websocket.MessageText, j)
			}
		}
		time.Sleep(time.Second)
	}
	mu.Lock()
	slices.Sort(tider)
	if len(tider) > 0 {
		fmt.Printf("ändringar når de andra på %d ms i median, %d ms för 99 %% (%d av %d)\n", tider[len(tider)/2].Milliseconds(),
			tider[len(tider)*99/100].Milliseconds(), len(tider), 5*(*n/100)*(*per-1))
	}
	mu.Unlock()

	// Alla skickar små paket genom reläet i fem sekunder.
	p := make([]byte, 200)
	var ut atomic.Int64
	t := time.Now()
	for i := range *n {
		vg.Add(1)
		go func() {
			defer vg.Done()
			till := i - i%*per + (i+1)%*per
			for time.Since(t) < 5*time.Second && rela[i] != nil {
				if rela[i].Write(ctx, websocket.MessageBinary, delat.LaggPaket(nil, wg[till], p)) != nil {
					return
				}
				ut.Add(1)
				time.Sleep(250 * time.Millisecond)
			}
		}()
	}
	vg.Wait()
	time.Sleep(500 * time.Millisecond)
	fmt.Printf("relä: %d paket skickade, %d framme (%.0f/s)\n", ut.Load(), fram.Load(), float64(fram.Load())/5)
}
