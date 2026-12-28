package delat

import (
	"bytes"
	"crypto/ed25519"
	"strings"
	"testing"
	"time"
)

func TestBiljett(t *testing.T) {
	pub, k, _ := ed25519.GenerateKey(nil)
	_, annan, _ := ed25519.GenerateKey(nil)
	nu := time.Now()
	b := Biljett{WG: NyPrivat().Publik(), Nat: 7, Ut: nu.Add(time.Minute).Unix()}
	if v, err := LasBiljett(b.Signera(k), pub, nu); err != nil || v != b {
		t.Fatal(v, err)
	}
	if _, err := LasBiljett(b.Signera(annan), pub, nu); err == nil {
		t.Fatal("fel nyckel godtogs")
	}
	if _, err := LasBiljett(b.Signera(k), pub, nu.Add(2*time.Minute)); err == nil {
		t.Fatal("utgången godtogs")
	}
	s := b.Signera(k)
	for i := range s {
		x := []byte(s)
		x[i] ^= 1
		if v, err := LasBiljett(string(x), pub, nu); err == nil && v != b {
			t.Fatal("ändrad godtogs")
		}
	}
	for _, x := range []string{"", ".", "a.b", s[:20]} {
		if _, err := LasBiljett(x, pub, nu); err == nil {
			t.Fatal("skräp godtogs")
		}
	}
}

func TestPaket(t *testing.T) {
	a, b := NyPrivat(), NyPrivat()
	m := LaggPaket(LaggPaket(nil, a, []byte("ett")), b, []byte("tvåa"))
	var ut []string
	if !DelaPaket(m, func(n Nyckel, p []byte) { ut = append(ut, string(p)) }) || strings.Join(ut, ",") != "ett,tvåa" {
		t.Fatal(ut)
	}
	for i := 1; i < len(m); i++ { // avhuggna får aldrig krascha
		DelaPaket(m[:i], func(Nyckel, []byte) {})
	}
	if DelaPaket(LaggPaket(nil, a, bytes.Repeat([]byte{1}, PaketMax+1)), func(Nyckel, []byte) {}) {
		t.Fatal("för stort paket godtogs")
	}
}

func TestRentNamn(t *testing.T) {
	for in, ut := range map[string]string{"Annas MacBook": "annas-macbook", "Kök.local": "kok", "": "dator", "localhost": "dator",
		"x\n1.2.3.4 bank.se": "x1", "---": "dator", "日本": "dator", strings.Repeat("a", 90): strings.Repeat("a", 40)} {
		if g := RentNamn(in); g != ut || RentNamn(g) != g {
			t.Errorf("%q gav %q, väntade %q", in, g, ut)
		}
	}
}
