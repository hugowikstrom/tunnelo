// dator provar klienten på den dator den körs på, med den riktiga installationen:
// Windows, Mac eller Linux. Styrservern, reläet och en granne körs i provet.
//
// Det installerar och avinstallerar Tunnelo. Kör det bara på en maskin som
// ändå slängs, till exempel hos GitHub Actions (.github/workflows/nat.yml).
//
//	paket/bygg.sh http://127.0.0.1:18080
//	dator -server TUNNELO-NAT -filer ../server/static/nat
package main

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/base64"
	"encoding/json"
	"flag"
	"fmt"
	"io"
	"log"
	"net"
	"net/http"
	"net/http/httputil"
	"net/netip"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"runtime"
	"strings"
	"time"
)

const (
	bas    = "http://127.0.0.1:18080"
	styr   = "127.0.0.1:18256"
	intern = "127.0.0.1:18257"
	konto  = "prov@exempel.se"
)

var (
	fel    int
	hemlig string
	win    = runtime.GOOS == "windows"
)

func prova(vad string, err error) bool {
	if err != nil {
		fmt.Printf("  FEL  %s: %v\n", vad, err)
		fel++
		return false
	}
	fmt.Printf("  ok   %s\n", vad)
	return true
}

func lika[T comparable](fick, vantade T) error {
	if fick != vantade {
		return fmt.Errorf("fick %v, väntade %v", fick, vantade)
	}
	return nil
}

// tills provar om tills det går, eller tiden är ute.
func tills(d time.Duration, f func() error) (err error) {
	for slut := time.Now().Add(d); ; time.Sleep(300 * time.Millisecond) {
		if err = f(); err == nil || time.Now().After(slut) {
			return
		}
	}
}

func kor(n string, a ...string) (string, error) {
	ctx, av := context.WithTimeout(context.Background(), 2*time.Minute)
	defer av()
	b, err := exec.CommandContext(ctx, n, a...).CombinedOutput()
	if err != nil {
		err = fmt.Errorf("%s %s: %w: %s", n, strings.Join(a, " "), err, strings.TrimSpace(string(b)))
	}
	return string(b), err
}

func program() string {
	if win {
		return filepath.Join(os.Getenv("ProgramFiles"), "Tunnelo", "tunnelo.exe")
	}
	return "/usr/local/bin/tunnelo"
}

// rot kör som administratör. På Windows är provet redan det.
func rot(n string, a ...string) (string, error) {
	if win {
		return kor(n, a...)
	}
	return kor("sudo", append([]string{n}, a...)...)
}

func installera(nyckel string) error {
	if win {
		f, err := filepath.Glob(filepath.Join(*filer, "tunnelo-*-setup.exe"))
		if err != nil || len(f) != 1 {
			return fmt.Errorf("installationsfilen: %v %v", f, err)
		}
		if _, err := kor(f[0], "/S"); err != nil || nyckel == "" {
			return err
		}
		_, err = kor(program(), "up", "--key", nyckel, "--name", "provdator")
		return err
	}
	k := "curl -fsSL " + bas + "/install.sh | sh -s --"
	if nyckel != "" {
		k += " --key " + nyckel + " --name provdator"
	}
	ut, err := kor("sh", "-c", k)
	fmt.Print(ut)
	return err
}

type status struct {
	Lage, Lank, Fel, Konto string
	Jag                    *struct {
		Namn string
		IP   netip.Addr
	}
	Datorer []struct {
		Namn, Direkt string
		Uppe         bool
	}
}

func las() (s status, err error) {
	ut, err := kor(program(), "status", "--json")
	if err == nil {
		err = json.Unmarshal([]byte(ut), &s)
	}
	return
}

func lage(l string) func() error {
	return func() error {
		s, err := las()
		if err == nil {
			err = lika(s.Lage, l)
		}
		return err
	}
}

func api(vag string, v url.Values) (ut map[string]any, err error) {
	metod, kropp := "POST", v.Encode()
	r, _ := http.NewRequest(metod, "http://"+intern+"/"+vag, strings.NewReader(kropp))
	r.Header.Set("Authorization", "Bearer "+hemlig)
	r.Header.Set("Content-Type", "application/x-www-form-urlencoded")
	s, err := http.DefaultClient.Do(r)
	if err != nil {
		return nil, err
	}
	defer s.Body.Close()
	b, _ := io.ReadAll(s.Body)
	if s.StatusCode >= 300 {
		return nil, fmt.Errorf("%s: %d %s", vag, s.StatusCode, b)
	}
	json.Unmarshal(b, &ut)
	return
}

func nyckel() string {
	m, err := api("nyckel", url.Values{"konto": {konto}})
	if err != nil {
		log.Fatal(err)
	}
	return m["nyckel"].(string)
}

func hostsFil() string {
	if win {
		return filepath.Join(os.Getenv("SystemRoot"), `System32\drivers\etc\hosts`)
	}
	return "/etc/hosts"
}

func hosts() string { b, _ := os.ReadFile(hostsFil()); return string(b) }

var (
	server = flag.String("server", "", "tunnelo-nat för den här datorn")
	filer  = flag.String("filer", "../server/static/nat", "det paket/bygg.sh byggde")
)

func main() {
	log.SetFlags(log.Ltime)
	flag.Parse()
	if os.Getenv("CI") == "" {
		log.Fatal("provet installerar och tar bort Tunnelo, så det körs bara när CI är satt")
	}
	ctx := context.Background()
	kat, err := os.MkdirTemp("", "natprov")
	if err != nil {
		log.Fatal(err)
	}
	b := make([]byte, 32)
	rand.Read(b)
	hemlig = base64.StdEncoding.EncodeToString(b)
	os.WriteFile(filepath.Join(kat, "intern"), []byte(hemlig), 0600)
	srv := exec.Command(*server, "--lyssna", styr, "--intern", intern, "--db", filepath.Join(kat, "nat.db"), "--adress", bas,
		"--internnyckel", filepath.Join(kat, "intern"), "--stun", "127.0.0.1:13478", "--stun-servrar", "127.0.0.1:13478", "--takt", "1000")
	srv.Stdout, srv.Stderr = os.Stdout, os.Stderr
	if err := srv.Start(); err != nil {
		log.Fatal(err)
	}
	// Samma vägar som i drift, där Caddy och portalen står framför.
	mux := http.NewServeMux()
	mux.Handle("/api/nat/", httputil.NewSingleHostReverseProxy(&url.URL{Scheme: "http", Host: styr}))
	mux.Handle("/static/nat/", http.StripPrefix("/static/nat/", http.FileServer(http.Dir(*filer))))
	mux.HandleFunc("/install.sh", func(w http.ResponseWriter, r *http.Request) {
		http.ServeFile(w, r, filepath.Join(*filer, "install.sh"))
	})
	go func() { log.Fatal(http.ListenAndServe(strings.TrimPrefix(bas, "http://"), mux)) }()
	if err := tills(15*time.Second, func() error {
		r, err := http.Get(bas + "/api/nat/rela/ping")
		if err == nil {
			r.Body.Close()
			err = lika(r.StatusCode, 204)
		}
		return err
	}); err != nil {
		log.Fatal(err)
	}

	g, err := nyGranne(ctx, bas, nyckel())
	if err != nil {
		log.Fatal(err)
	}
	data := make([]byte, 64<<20)
	rand.Read(data)
	summa := sha256.Sum256(data)
	l, err := g.Nat.ListenTCP(&net.TCPAddr{Port: 80})
	if err != nil {
		log.Fatal(err)
	}
	go http.Serve(l, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method == "POST" {
			h := sha256.New()
			io.Copy(h, r.Body)
			fmt.Fprintf(w, "%x", h.Sum(nil))
			return
		}
		if r.URL.Path == "/data" {
			w.Write(data)
			return
		}
		fmt.Fprint(w, "hej")
	}))
	// Det grannen ska nå på den här datorn.
	hl, err := net.Listen("tcp4", ":18090")
	if err != nil {
		log.Fatal(err)
	}
	go http.Serve(hl, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { fmt.Fprint(w, "hej granne") }))

	fore := hosts()
	k := &http.Client{Transport: &http.Transport{DisableKeepAlives: true}, Timeout: time.Minute}
	hamta := func(c *http.Client, u string) (string, error) {
		r, err := c.Get(u)
		if err != nil {
			return "", err
		}
		defer r.Body.Close()
		b, err := io.ReadAll(r.Body)
		return string(b), err
	}
	halsa := func() error { // via namnet, så att hosts-filen också provas
		s, err := hamta(&http.Client{Transport: &http.Transport{DisableKeepAlives: true}, Timeout: 5 * time.Second}, "http://granne.tunnelo/")
		if err == nil {
			err = lika(s, "hej")
		}
		return err
	}

	fmt.Println("1. Installera")
	if !prova("installationen", installera(nyckel())) {
		felsok()
		os.Exit(1)
	}
	prova("ansluten", tills(20*time.Second, lage("uppe")))
	s, err := las()
	if err != nil || s.Jag == nil {
		prova("status", fmt.Errorf("%+v %v", s, err))
		felsok()
		os.Exit(1)
	}
	jag := s.Jag.IP
	prova("namnet", lika(s.Jag.Namn, "provdator"))
	ut, err := kor(program(), "status")
	prova("status utan extra behörighet", err)
	fmt.Println(ut)
	if !win {
		_, err := kor(program(), "down")
		if err == nil {
			err = fmt.Errorf("fick koppla ner utan sudo")
		} else {
			err = nil
		}
		prova("bara administratören får koppla ner", err)
	}

	fmt.Println("2. Trafik")
	prova("når grannen på namnet", tills(20*time.Second, halsa))
	if win {
		_, err = kor("ping", "-n", "2", "granne.tunnelo")
	} else {
		_, err = kor("ping", "-c", "2", "granne.tunnelo")
	}
	prova("ping", err)
	gk := &http.Client{Transport: &http.Transport{DialContext: g.Nat.DialContext, DisableKeepAlives: true}, Timeout: 10 * time.Second}
	prova("grannen når hit", func() error {
		s, err := hamta(gk, fmt.Sprintf("http://%s:18090/", jag))
		if err == nil {
			err = lika(s, "hej granne")
		}
		return err
	}())
	prova("direkt väg", tills(30*time.Second, func() error {
		halsa()
		s, err := las()
		if err == nil && (len(s.Datorer) != 1 || s.Datorer[0].Direkt == "") {
			err = fmt.Errorf("%+v", s.Datorer)
		}
		return err
	}))
	ut, err = kor(program(), "ping", "granne")
	prova("tunnelo ping", err)
	fmt.Print(ut)
	t := time.Now()
	in, err := hamta(k, "http://granne.tunnelo/data")
	if err == nil {
		err = lika(sha256.Sum256([]byte(in)), summa)
	}
	prova(fmt.Sprintf("64 MB in, %.0f Mbit/s", float64(len(in))*8/1e6/time.Since(t).Seconds()), err)
	t = time.Now()
	err = func() error {
		r, err := k.Post("http://granne.tunnelo/", "application/octet-stream", strings.NewReader(string(data)))
		if err != nil {
			return err
		}
		defer r.Body.Close()
		b, _ := io.ReadAll(r.Body)
		return lika(string(b), fmt.Sprintf("%x", summa))
	}()
	prova(fmt.Sprintf("64 MB ut, %.0f Mbit/s", float64(len(data))*8/1e6/time.Since(t).Seconds()), err)

	fmt.Println("3. Tjänsten")
	prova("döda den", doda())
	prova("den kommer tillbaka", tills(40*time.Second, halsa))
	prova("starta om", startaOm())
	prova("den är tillbaka", tills(30*time.Second, halsa))
	_, err = rot(program(), "down")
	prova("koppla ner", err)
	prova("nerkopplad", lage("av")())
	prova("hosts-filen är återställd", lika(hosts(), fore))
	if halsa() == nil {
		prova("grannen går inte att nå", fmt.Errorf("den svarade"))
	}
	_, err = rot(program(), "up")
	prova("koppla upp", err)
	prova("når grannen", tills(20*time.Second, halsa))

	fmt.Println("4. Installera ovanpå")
	prova("installationen", installera(""))
	prova("når grannen", tills(30*time.Second, halsa))
	s, err = las()
	if err == nil && s.Jag != nil {
		err = lika(s.Jag.IP, jag)
	}
	prova("samma dator", err)

	fmt.Println("5. Borttagen, och in igen med länken")
	id, err := enhetsID("provdator")
	if err == nil {
		_, err = api("bort", url.Values{"konto": {konto}, "id": {id}})
	}
	prova("ta bort den", err)
	prova("den vet om det", tills(15*time.Second, lage("utloggad")))
	klar := make(chan error, 1)
	go func() { _, err := rot(program(), "up", "--name", "provdator"); klar <- err }()
	prova("godkänn koden", tills(20*time.Second, func() error {
		ut, err := rot(program(), "status")
		kod := regexp.MustCompile(`[A-Z0-9]{4}-[A-Z0-9]{4}`).FindString(ut)
		if err != nil || kod == "" {
			// status visar bara länken för den som får ändra, så fråga tjänsten direkt.
			kod, err = kodFranTjansten()
			if err != nil {
				return err
			}
		}
		_, err = api("godkann", url.Values{"konto": {konto}, "kod": {kod}})
		return err
	}))
	select {
	case err = <-klar:
	case <-time.After(60 * time.Second):
		err = fmt.Errorf("tunnelo up blev aldrig klar")
	}
	prova("tunnelo up", err)
	prova("når grannen", tills(20*time.Second, halsa))

	if fel > 0 {
		felsok()
	}
	fmt.Println("6. Avinstallera")
	prova("avinstallationen", avinstallera())
	prova("hosts-filen är återställd", tills(10*time.Second, func() error { return lika(hosts(), fore) }))
	prova("inget kvar", tills(30*time.Second, rester))
	srv.Process.Kill()
	if fel > 0 {
		fmt.Printf("%d fel\n", fel)
		os.Exit(1)
	}
	fmt.Println("allt gick bra")
}

func enhetsID(namn string) (string, error) {
	r, _ := http.NewRequest("GET", "http://"+intern+"/enheter?konto="+url.QueryEscape(konto), nil)
	r.Header.Set("Authorization", "Bearer "+hemlig)
	s, err := http.DefaultClient.Do(r)
	if err != nil {
		return "", err
	}
	defer s.Body.Close()
	var l []struct {
		ID   int64
		Namn string
	}
	if err := json.NewDecoder(s.Body).Decode(&l); err != nil {
		return "", err
	}
	for _, d := range l {
		if d.Namn == namn {
			return fmt.Sprint(d.ID), nil
		}
	}
	return "", fmt.Errorf("%s finns inte", namn)
}

func kodFranTjansten() (string, error) {
	var ut string
	var err error
	if win {
		s, e := las()
		ut, err = s.Lank, e
	} else {
		ut, err = rot("curl", "-s", "--unix-socket", "/var/run/tunnelo/styr", "http://tunnelo/status")
	}
	if err != nil {
		return "", err
	}
	kod := regexp.MustCompile(`[A-Z0-9]{4}-[A-Z0-9]{4}`).FindString(ut)
	if kod == "" {
		return "", fmt.Errorf("ingen kod i %q", ut)
	}
	return kod, nil
}

func doda() (err error) {
	if win {
		_, err = kor("taskkill", "/F", "/IM", "tunnelo.exe")
	} else {
		_, err = rot("pkill", "-9", "-x", "tunnelo")
	}
	return
}

func startaOm() (err error) {
	switch runtime.GOOS {
	case "windows":
		_, err = kor("powershell", "-NoProfile", "-Command", "Restart-Service Tunnelo -ErrorAction Stop")
	case "darwin":
		_, err = rot("launchctl", "kickstart", "-k", "system/com.nattviken.tunnelo")
	default:
		_, err = rot("systemctl", "restart", "tunnelo")
	}
	return
}

func avinstallera() (err error) {
	if win {
		// Den startar en kopia av sig själv och svarar direkt, så resten väntas in.
		_, err = kor(filepath.Join(filepath.Dir(program()), "avinstallera.exe"), "/S")
		return
	}
	if _, err = rot(program(), "avinstallera"); err == nil {
		_, err = rot("rm", program())
	}
	return
}

func rester() error {
	finns := func(f ...string) error {
		for _, x := range f {
			if _, err := os.Lstat(x); err == nil {
				return fmt.Errorf("%s finns kvar", x)
			}
		}
		return nil
	}
	switch runtime.GOOS {
	case "windows":
		if _, err := kor("sc", "query", "Tunnelo"); err == nil {
			return fmt.Errorf("tjänsten finns kvar")
		}
		p, _ := kor("reg", "query", `HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment`, "/v", "Path")
		if strings.Contains(p, "Tunnelo") {
			return fmt.Errorf("PATH: %s", p)
		}
		return finns(program(), filepath.Join(filepath.Dir(program()), "wintun.dll"), filepath.Join(os.Getenv("ProgramData"), "Tunnelo"))
	case "darwin":
		if _, err := rot("launchctl", "print", "system/com.nattviken.tunnelo"); err == nil {
			return fmt.Errorf("tjänsten finns kvar")
		}
		if ut, _ := kor("netstat", "-rn", "-f", "inet"); strings.Contains(ut, "10.213") {
			return fmt.Errorf("rutten finns kvar")
		}
		return finns("/Library/Application Support/Tunnelo", "/Library/LaunchDaemons/com.nattviken.tunnelo.plist",
			"/Library/PrivilegedHelperTools/tunnelo", "/var/run/tunnelo")
	}
	return finns("/etc/systemd/system/tunnelo.service", "/var/lib/tunnelo")
}

// felsok skriver det som behövs för att förstå ett fel på en maskin man inte når.
func felsok() {
	fmt.Println("--- felsökning")
	visa := func(n string, a ...string) {
		ut, err := rot(n, a...)
		fmt.Printf("$ %s %s (%v)\n%s\n", n, strings.Join(a, " "), err, ut)
	}
	visa(program(), "status", "--json")
	switch runtime.GOOS {
	case "windows":
		visa("cmd", "/C", "type", filepath.Join(os.Getenv("ProgramData"), "Tunnelo", "logg.txt"))
		visa("sc", "query", "Tunnelo")
		visa("netsh", "interface", "ipv4", "show", "interfaces")
		visa("route", "print", "-4")
	case "darwin":
		visa("tail", "-n", "60", "/var/log/tunnelo.log")
		visa("launchctl", "print", "system/com.nattviken.tunnelo")
		visa("ifconfig")
		visa("netstat", "-rn", "-f", "inet")
	default:
		visa("journalctl", "-u", "tunnelo", "-n", "60", "--no-pager")
		visa("ip", "route")
	}
	fmt.Println(hosts())
}
