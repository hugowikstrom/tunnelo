package klient

import (
	"net/netip"
	"os"
	"path/filepath"
	"testing"
)

func TestHosts(t *testing.T) {
	ip := map[string]netip.Addr{"bo": netip.MustParseAddr("10.213.1.2")}
	for _, fore := range []string{"127.0.0.1 localhost\n", "127.0.0.1 localhost\r\n# egen\r\n", "127.0.0.1 localhost\n# efter\n10.0.0.1 x\n"} {
		f := filepath.Join(t.TempDir(), "hosts")
		os.WriteFile(f, []byte(fore), 0644)
		for range 2 {
			if err := skrivHosts(f, ip); err != nil {
				t.Fatal(err)
			}
		}
		if err := skrivHosts(f, nil); err != nil {
			t.Fatal(err)
		}
		if b, _ := os.ReadFile(f); string(b) != fore {
			t.Fatalf("%q blev %q", fore, b)
		}
	}
	f := filepath.Join(t.TempDir(), "hosts")
	os.WriteFile(f, []byte(hostsStart+"\n1.2.3.4 x\n"), 0644)
	if skrivHosts(f, ip) == nil {
		t.Fatal("trasigt märke ska inte röras")
	}
}
