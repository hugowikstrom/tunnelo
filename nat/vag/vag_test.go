package vag

import (
	"net/netip"
	"testing"

	"github.com/hugowikstrom/tunnelo/nat/delat"
	"golang.org/x/crypto/nacl/box"
)

func TestStun(t *testing.T) {
	for _, a := range []string{"203.0.113.9:4711", "[2001:db8::7]:65535"} {
		nr := stunNr{1, 2, 3, 9: 7}
		s := StunSvar(stunFraga(nr), netip.MustParseAddrPort(a))
		n, ut, ok := stunLas(s)
		if !ok || n != nr || ut.String() != a {
			t.Fatal(a, ut, ok)
		}
		for i := range s {
			stunLas(s[:i])
		}
	}
}

func TestSok(t *testing.T) {
	a, b, c := delat.NyPrivat(), delat.NyPrivat(), delat.NyPrivat()
	delad := func(priv, pub delat.Nyckel) *[32]byte {
		var d [32]byte
		x, y := [32]byte(pub), [32]byte(priv)
		box.Precompute(&d, &x, &y)
		return &d
	}
	ap := [32]byte(a.Publik())
	p := forsegla(sokMed{Typ: sokPing, Nr: 5}, &ap, delad(a, b.Publik()))
	if !arSok(p) || arStun(p) || p[0] >= 1 && p[0] <= 4 {
		t.Fatal("känns inte igen")
	}
	if m, ok := oppna(p, delad(b, a.Publik())); !ok || m.Nr != 5 {
		t.Fatal(m, ok)
	}
	if _, ok := oppna(p, delad(c, a.Publik())); ok {
		t.Fatal("en tredje kunde läsa")
	}
	p[len(p)-1] ^= 1
	if _, ok := oppna(p, delad(b, a.Publik())); ok {
		t.Fatal("ändrat paket godtogs")
	}
}
