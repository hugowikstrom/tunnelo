package server

import (
	"context"
	"crypto/ed25519"
	"net/http"
	"net/http/httptest"
	"net/url"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"
	"github.com/hugowikstrom/tunnelo/nat/delat"
)

func nyStyr(t *testing.T) *Styr {
	l, err := OppnaLager(filepath.Join(t.TempDir(), "n.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { l.db.Close() })
	s, err := NyStyr(l)
	if err != nil {
		t.Fatal(err)
	}
	s.Intern = "hemlig"
	return s
}

func reg(namn string) delat.Registrering {
	return delat.Registrering{Namn: namn, OS: "linux", WG: delat.NyPrivat().Publik(), Sok: delat.NyPrivat().Publik(), Hemlighet: delat.Hemlig()}
}

func TestLangaNamn(t *testing.T) {
	s := nyStyr(t)
	sett := map[string]bool{}
	for range 12 {
		_, d, err := s.L.LaggTill("a", reg(strings.Repeat("x", 60)))
		if err != nil || sett[d.Namn] || delat.RentNamn(d.Namn) != d.Namn {
			t.Fatal(d.Namn, err) // klienterna hoppar över namn som inte är rena
		}
		sett[d.Namn] = true
	}
}

func TestNatIDAteranvandsInte(t *testing.T) {
	s := nyStyr(t)
	a, _, _ := s.L.LaggTill("a", reg("x"))
	s.L.BortKonto(a)
	if b, _, _ := s.L.LaggTill("b", reg("x")); a == b {
		t.Fatal("ett nytt konto fick det gamlas nät")
	}
	if r, err := s.L.INat(a); err != nil || len(r) != 0 {
		t.Fatal("datorerna finns kvar")
	}
}

func TestOkandEnhet(t *testing.T) {
	s := nyStyr(t)
	w := httptest.NewRecorder()
	r := httptest.NewRequest("GET", "/api/nat/styr", nil)
	r.Header.Set("Authorization", "Bearer x")
	s.Publik().ServeHTTP(w, r)
	if w.Code != 401 || w.Header().Get(delat.OkandEnhet) == "" {
		t.Fatal(w.Code, w.Header())
	}
	s.L.db.Close() // databasen trasig: datorn får inte tro att den är borttagen
	w = httptest.NewRecorder()
	s.Publik().ServeHTTP(w, r)
	if w.Code != 500 || w.Header().Get(delat.OkandEnhet) != "" {
		t.Fatal(w.Code)
	}
}

func TestInternKraverNyckel(t *testing.T) {
	s := nyStyr(t)
	for _, n := range []string{"", "Bearer ", "Bearer fel"} {
		w := httptest.NewRecorder()
		r := httptest.NewRequest("POST", "/nyckel?"+url.Values{"konto": {"a"}}.Encode(), nil)
		r.Header.Set("Authorization", n)
		if s.InternHTTP().ServeHTTP(w, r); w.Code != 403 {
			t.Fatal(n, w.Code)
		}
	}
}

func TestRelaBiljett(t *testing.T) {
	pub, k, _ := ed25519.GenerateKey(nil)
	h := NyttRela(pub, 1e6)
	m := http.NewServeMux()
	h.Registrera(m)
	srv := httptest.NewServer(m)
	defer srv.Close()
	ctx, av := context.WithTimeout(context.Background(), 20*time.Second)
	defer av()
	bil := func(wg delat.Nyckel, nat int64, sek int) string {
		return delat.Biljett{WG: wg, Nat: nat, Ut: time.Now().Add(time.Duration(sek) * time.Second).Unix()}.Signera(k)
	}
	ring := func(b string) (*websocket.Conn, error) {
		w, _, err := websocket.Dial(ctx, srv.URL+"/api/nat/rela", &websocket.DialOptions{HTTPHeader: http.Header{"Authorization": {"Bearer " + b}}})
		return w, err
	}
	a, b, c := delat.NyPrivat(), delat.NyPrivat(), delat.NyPrivat()
	wa, err := ring(bil(a, 1, 60))
	if err != nil {
		t.Fatal(err)
	}
	wb, _ := ring(bil(b, 1, 2))
	wc, _ := ring(bil(c, 2, 60))
	if _, err := ring(bil(a, 1, -1)); err == nil {
		t.Fatal("utgången biljett släpptes in")
	}
	lever := func() bool {
		wa.Write(ctx, websocket.MessageBinary, delat.LaggPaket(nil, b, []byte("hej")))
		kort, av := context.WithTimeout(ctx, 2*time.Second)
		defer av()
		_, d, err := wb.Read(kort)
		return err == nil && delat.Nyckel(d[:32]) == a
	}
	time.Sleep(100 * time.Millisecond)
	// c är i ett annat nät och når inte b.
	wc.Write(ctx, websocket.MessageBinary, delat.LaggPaket(nil, b, []byte("smyg")))
	wb.Write(ctx, websocket.MessageText, []byte(bil(b, 1, 60)))
	time.Sleep(2500 * time.Millisecond)
	if !lever() {
		t.Fatal("en förnyad biljett höll inte förbindelsen vid liv")
	}
	wb.Write(ctx, websocket.MessageText, []byte(bil(b, 2, 60)))
	time.Sleep(200 * time.Millisecond)
	if lever() {
		t.Fatal("en biljett till ett annat nät godtogs")
	}
	kort, _ := ring(bil(b, 1, 1))
	if _, _, err := kort.Read(ctx); err == nil {
		t.Fatal("förbindelsen överlevde sin biljett")
	}
}
