package klient

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log"
	"net"
	"net/http"
	"net/url"
	"os"
	"os/signal"
	"runtime"
	"strings"
	"time"

	"github.com/hugowikstrom/tunnelo/nat/delat"
)

var svenska = arSvenska()

func arSvenska() bool {
	for _, k := range []string{"LC_ALL", "LC_MESSAGES", "LANG"} {
		if v := os.Getenv(k); v != "" {
			return strings.HasPrefix(v, "sv")
		}
	}
	return systemSvenska()
}

// T väljer språk.
func T(sv, en string) string {
	if svenska {
		return sv
	}
	return en
}

var hjalp = T(`Tunnelo sätter dina datorer på samma nät, var de än står.

  tunnelo up            anslut den här datorn (första gången öppnas en länk)
  tunnelo down          koppla ner, utan att glömma datorn
  tunnelo status        dina datorer, och hur de nås
  tunnelo ping NAMN     mät vägen till en dator
  tunnelo ip [NAMN]     visa adressen
  tunnelo open          öppna dina datorer i webbläsaren
  tunnelo version

  tunnelo up --nyckel tn-…   anslut utan webbläsare
  tunnelo up --namn NAMN     välj namn på datorn
  tunnelo installera --server https://…   byt till en annan server

En dator nås på NAMN.tunnelo, till exempel: ssh anna@server.tunnelo
`, `Tunnelo puts your computers on the same network, wherever they are.

  tunnelo up            connect this computer (opens a link the first time)
  tunnelo down          disconnect, without forgetting the computer
  tunnelo status        your computers, and how they are reached
  tunnelo ping NAME     measure the path to a computer
  tunnelo ip [NAME]     show the address
  tunnelo open          open your computers in the browser
  tunnelo version

  tunnelo up --key tn-…    connect without a browser
  tunnelo up --name NAME   choose a name for the computer
  tunnelo installera --server https://…   switch to another server

Reach a computer at NAME.tunnelo, for example: ssh anna@server.tunnelo
`)

// Kommando är hela programmet. Svaret är slutkoden.
func Kommando(arg []string) int {
	log.SetFlags(0)
	if len(arg) == 0 {
		fmt.Print(hjalp)
		return 0
	}
	flagga := func(namn ...string) string {
		for i, a := range arg {
			for _, n := range namn {
				if a == "--"+n && i+1 < len(arg) {
					return arg[i+1]
				}
				if v, ok := strings.CutPrefix(a, "--"+n+"="); ok {
					return v
				}
			}
		}
		return ""
	}
	andra := ""
	if len(arg) > 1 && !strings.HasPrefix(arg[1], "-") {
		andra = arg[1]
	}
	var err error
	switch arg[0] {
	case "up":
		err = upp(flagga("nyckel", "key"), flagga("namn", "name"))
	case "down":
		var s Status
		if err = fraga("POST", "/ner", nil, &s); err == nil {
			fmt.Println(T("Nerkopplad.", "Disconnected."))
		}
	case "status":
		err = status(len(arg) > 1 && arg[1] == "--json")
	case "ip":
		err = visaIP(andra)
	case "ping":
		err = ping(andra)
	case "open":
		err = oppna()
	case "version", "--version":
		fmt.Println(Version, runtime.GOOS+"/"+runtime.GOARCH)
	case "tjanst":
		err = korSomTjanst(func(ctx context.Context) error {
			t, err := NyTjanst()
			if err != nil {
				return err
			}
			log.Printf("tunnelo %s", Version)
			return t.Kor(ctx)
		})
	case "installera":
		// En annan server än den programmet byggdes för. Datorn får då en ny identitet.
		if s := strings.TrimRight(flagga("server"), "/"); s != "" {
			if u, fel := url.Parse(s); fel != nil || u.Host == "" || u.Scheme != "https" && u.Scheme != "http" {
				err = errors.New(T("--server ska vara en webbadress", "--server must be a web address"))
				break
			}
			Stoppa()
			os.Setenv("TUNNELO_SERVER", s)
			if _, err = NyTjanst(); err != nil {
				break
			}
		}
		err = Installera()
	case "stoppa":
		err = Stoppa()
	case "avinstallera":
		skrivHosts(hostsFil(), nil)
		err = Avinstallera()
	case "help", "-h", "--help":
		fmt.Print(hjalp)
	default:
		fmt.Fprint(os.Stderr, hjalp)
		return 2
	}
	if err != nil {
		fmt.Fprintln(os.Stderr, "tunnelo:", err)
		return 1
	}
	return 0
}

// fraga talar med tjänsten. Allt utom att läsa status kräver full behörighet.
func fraga(metod, vag string, v url.Values, ut any) error {
	return fragaSom(metod == "POST", metod, vag, v, ut)
}

func fragaSom(full bool, metod, vag string, v url.Values, ut any) error {
	k := http.Client{Transport: &http.Transport{DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) { return ring(ctx, full) }}}
	r, err := http.NewRequest(metod, "http://tunnelo"+vag+"?"+v.Encode(), nil)
	if err != nil {
		return err
	}
	s, err := k.Do(r)
	if err != nil {
		if errors.Is(err, os.ErrPermission) {
			return errors.New(T("kräver administratör, prova med sudo", "needs administrator rights, try sudo"))
		}
		return errors.New(T("tjänsten är inte igång", "the service is not running") + startTips)
	}
	defer s.Body.Close()
	b, _ := io.ReadAll(s.Body)
	if s.StatusCode != 200 {
		return errors.New(strings.TrimSpace(string(b)))
	}
	return json.Unmarshal(b, ut)
}

func upp(nyckel, namn string) error {
	v := url.Values{"nyckel": {nyckel}, "namn": {namn}}
	var s Status
	var err error
	// Precis efter installationen kan tjänsten behöva några sekunder.
	for i := range 20 {
		if err = fraga("POST", "/upp", v, &s); err == nil || i > 0 && fragaSom(true, "GET", "/status", nil, &s) == nil {
			break
		}
		time.Sleep(250 * time.Millisecond)
	}
	if err != nil {
		return err
	}
	ctx, av := signal.NotifyContext(context.Background(), os.Interrupt)
	defer av()
	visad := ""
	for start := time.Now(); ; {
		if s.Lank != "" && s.Lank != visad {
			visad = s.Lank
			fmt.Printf("\n%s\n\n    %s\n\n", T("Logga in och godkänn datorn här:", "Log in and approve this computer here:"), s.Lank)
			oppnaLank(s.Lank)
			start = time.Now().Add(15 * time.Minute)
		}
		switch s.Lage {
		case "uppe":
			fmt.Printf(T("Klart. Den här datorn heter %s.%s, har adressen %s och hör till %s.\n",
				"Done. This computer is %s.%s with address %s, in the network of %s.\n"), s.Jag.Namn, delat.Doman, s.Jag.IP, s.Konto)
			return nil
		case "utloggad", "av":
			if s.Fel != "" {
				return errors.New(s.Fel)
			}
			return errors.New(T("avbrutet", "cancelled"))
		}
		if time.Since(start) > 30*time.Second {
			return fmt.Errorf(T("ingen kontakt än: %s. Datorn fortsätter försöka", "no contact yet: %s. The computer keeps trying"), s.Fel)
		}
		select {
		case <-ctx.Done():
			return errors.New(T("avbrutet", "cancelled"))
		case <-time.After(300 * time.Millisecond):
		}
		if err := fragaSom(true, "GET", "/status", nil, &s); err != nil {
			return err
		}
	}
}

func status(somJSON bool) error {
	var s Status
	if err := fraga("GET", "/status", nil, &s); err != nil {
		return err
	}
	if somJSON {
		b, _ := json.MarshalIndent(s, "", "  ")
		fmt.Println(string(b))
		return nil
	}
	switch s.Lage {
	case "utloggad":
		fmt.Println(T("Inte med i något nät. Kör: tunnelo up", "Not part of a network. Run: tunnelo up"))
	case "av":
		fmt.Println(T("Nerkopplad. Kör: tunnelo up", "Disconnected. Run: tunnelo up"))
	case "vantar":
		fmt.Println(T("Väntar på godkännande i webbläsaren.", "Waiting for approval in the browser."), s.Lank)
	case "ansluter":
		fmt.Println(T("Ansluter…", "Connecting…"), s.Fel)
	}
	if s.Lage != "uppe" {
		if s.Lage == "utloggad" && s.Fel != "" {
			fmt.Println(s.Fel)
		}
		return nil
	}
	rader := [][4]string{{s.Jag.IP.String(), s.Jag.Namn, osNamn(s.Jag.OS), T("den här datorn", "this computer")}}
	for _, d := range s.Datorer {
		v := ""
		switch {
		case !d.Uppe:
			v = T("frånkopplad", "offline")
		case d.Direkt != "":
			v = fmt.Sprintf(T("direkt %s, %s", "direct %s, %s"), d.Direkt, ms(d.RTT))
		case d.Aktiv:
			v = T("via relä", "via relay")
		default:
			v = T("vilar", "idle")
		}
		if d.In+d.Lage.Ut > 0 {
			v += fmt.Sprintf(T(", in %s, ut %s", ", in %s, out %s"), storlek(d.In), storlek(d.Ut))
		}
		rader = append(rader, [4]string{d.IP.String(), d.Namn, osNamn(d.OS), v})
	}
	var b [3]int
	for _, r := range rader {
		for i := range b {
			b[i] = max(b[i], len(r[i]))
		}
	}
	for _, r := range rader {
		fmt.Printf("%-*s  %-*s  %-*s  %s\n", b[0], r[0], b[1], r[1], b[2], r[2], r[3])
	}
	if s.Fel != "" {
		fmt.Println("\n" + s.Fel)
	}
	if s.SvarNat {
		fmt.Println(T("\nDin router byter port för varje mottagare, så fler förbindelser än vanligt går via relä.",
			"\nYour router changes port for every destination, so more connections than usual use the relay."))
	}
	return nil
}

func osNamn(s string) string {
	switch s {
	case "darwin":
		return "macOS"
	case "windows":
		return "Windows"
	case "linux":
		return "Linux"
	}
	return s
}

func ms(d time.Duration) string { return fmt.Sprintf("%.1f ms", float64(d.Microseconds())/1000) }

func storlek(n int64) string {
	f := float64(n)
	for _, e := range []string{"B", "kB", "MB", "GB"} {
		if f < 1000 {
			return fmt.Sprintf("%.3g %s", f, e)
		}
		f /= 1000
	}
	return fmt.Sprintf("%.1f TB", f)
}

func visaIP(namn string) error {
	var s Status
	if err := fraga("GET", "/status", nil, &s); err != nil {
		return err
	}
	if s.Jag == nil {
		return errors.New(T("inte ansluten", "not connected"))
	}
	if namn == "" {
		fmt.Println(s.Jag.IP)
		return nil
	}
	for _, d := range s.Datorer {
		if d.Namn == strings.TrimSuffix(strings.ToLower(namn), "."+delat.Doman) {
			fmt.Println(d.IP)
			return nil
		}
	}
	return errors.New(T("ingen sådan dator", "no such computer"))
}

func ping(namn string) error {
	if namn == "" {
		return errors.New(T("vilken dator?", "which computer?"))
	}
	svar := false
	for i := range 10 {
		var p struct {
			OK        bool
			RTT       time.Duration
			Vag, Namn string
		}
		if err := fraga("GET", "/ping", url.Values{"namn": {namn}}, &p); err != nil {
			return err
		}
		relä := strings.HasPrefix(p.Vag, "relä")
		if p.OK {
			svar = true
			v := T("direkt ", "direct ") + p.Vag
			if relä {
				v = T("via relä", "via relay")
			}
			fmt.Printf(T("svar från %s: %s, %s\n", "reply from %s: %s, %s\n"), p.Namn, ms(p.RTT), v)
			if !relä || i == 9 {
				return nil
			}
		} else {
			fmt.Printf(T("%s svarar inte\n", "%s does not reply\n"), p.Namn)
			if i >= 3 && !svar {
				return errors.New(T("inget svar", "no reply"))
			}
		}
		time.Sleep(700 * time.Millisecond)
	}
	return nil
}

// oppna är genvägen i startmenyn: fortsätt där användaren är.
func oppna() error {
	var s Status
	if err := fraga("GET", "/status", nil, &s); err != nil {
		return err
	}
	if s.Lage == "utloggad" || s.Lage == "av" {
		return upp("", "")
	}
	l := s.Server + "/nat"
	if s.Lank != "" {
		l = s.Lank
	}
	if !oppnaLank(l) {
		fmt.Println(l)
	}
	return nil
}
