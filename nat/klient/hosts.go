package klient

import (
	"errors"
	"fmt"
	"net/netip"
	"os"
	"slices"
	"strings"

	"github.com/hugowikstrom/tunnelo/nat/delat"
)

const (
	hostsStart = "# tunnelo start (ändras av programmet)"
	hostsSlut  = "# tunnelo slut"
)

func hostsFil() string {
	if f := os.Getenv("TUNNELO_HOSTS"); f != "" {
		return f
	}
	return hostsStandard
}

// skrivHosts lägger datornamnen i hosts-filen, mellan två märken. Allt annat i
// filen lämnas orört. Filen skrivs på plats: i en behållare är den ofta
// monterad för sig och går inte att byta ut.
func skrivHosts(fil string, namn map[string]netip.Addr) error {
	b, err := os.ReadFile(fil)
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return err
	}
	gammal := string(b)
	nl := "\n"
	if strings.Contains(gammal, "\r\n") {
		nl = "\r\n"
	}
	ny := gammal
	if i := strings.Index(ny, hostsStart); i >= 0 {
		j := strings.Index(ny[i:], hostsSlut)
		if j < 0 {
			return errors.New("märket för slutet saknas i " + fil)
		}
		ny = ny[:i] + strings.TrimPrefix(ny[i+j+len(hostsSlut):], nl)
	}
	if len(namn) > 0 {
		if ny != "" && !strings.HasSuffix(ny, "\n") {
			ny += nl
		}
		l := []string{hostsStart}
		var ordn []string
		for n := range namn {
			ordn = append(ordn, n)
		}
		slices.Sort(ordn)
		for _, n := range ordn {
			l = append(l, fmt.Sprintf("%s\t%s.%s", namn[n], n, delat.Doman))
		}
		ny += strings.Join(append(l, hostsSlut), nl) + nl
	}
	if ny == gammal {
		return nil
	}
	return os.WriteFile(fil, []byte(ny), 0644)
}
