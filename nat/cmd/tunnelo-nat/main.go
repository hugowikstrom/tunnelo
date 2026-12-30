// tunnelo-nat är servern för nätet mellan datorer: styrserver, relä eller båda.
//
//	tunnelo-nat                         styrserver och relä i samma process
//	tunnelo-nat --bara-rela --nyckel K  ett extra relä på en annan maskin
//	tunnelo-nat --visa-nyckel           nyckeln som extra reläer behöver
package main

import (
	"crypto/ed25519"
	"encoding/base64"
	"encoding/json"
	"flag"
	"fmt"
	"log"
	"net/http"
	"os"
	"runtime"
	"strings"
	"time"

	"github.com/hugowikstrom/tunnelo/nat/delat"
	"github.com/hugowikstrom/tunnelo/nat/server"
)

func main() {
	log.SetFlags(0)
	port := flag.String("lyssna", "127.0.0.1:8256", "det Caddy skickar /api/nat/* till")
	intern := flag.String("intern", "127.0.0.1:8257", "för webbappen, aldrig utåt")
	db := flag.String("db", "nat.db", "databasen")
	adress := flag.String("adress", "https://tunnelo.nattviken.com", "webbplatsens adress")
	relaer := flag.String("relaer", "", "fil med reläer: [{\"id\":\"..\",\"url\":\"https://..\"}]. Utan fil används bara det här")
	stun := flag.String("stun-servrar", "stun.cloudflare.com:3478,stun.l.google.com:19302", "där datorerna får veta sin yttre adress")
	stunLyssna := flag.String("stun", "", "svara själv på STUN, till exempel :3478")
	nyckelfil := flag.String("internnyckel", "", "fil med nyckeln som delas med webbappen")
	bara := flag.Bool("bara-rela", false, "bara relä")
	pub := flag.String("nyckel", "", "styrserverns publika nyckel, för --bara-rela")
	visa := flag.Bool("visa-nyckel", false, "skriv den publika nyckeln")
	takt := flag.Int("takt", 50, "Mbit/s som mest från varje dator genom reläet")
	flag.Parse()

	mux := http.NewServeMux()
	var k ed25519.PublicKey
	var styr *server.Styr
	if *bara {
		b, err := base64.StdEncoding.DecodeString(*pub)
		if err != nil || len(b) != ed25519.PublicKeySize {
			log.Fatal("--nyckel saknas eller är fel")
		}
		k = b
	} else {
		l, err := server.OppnaLager(*db)
		if err != nil {
			log.Fatal(err)
		}
		if styr, err = server.NyStyr(l); err != nil {
			log.Fatal(err)
		}
		k = styr.Sign.Public().(ed25519.PublicKey)
		if *visa {
			fmt.Println(base64.StdEncoding.EncodeToString(k))
			return
		}
		styr.Adress = strings.TrimSuffix(*adress, "/")
		styr.Relaer = []delat.Rela{{ID: "hem", URL: styr.Adress}}
		if *relaer != "" {
			b, err := os.ReadFile(*relaer)
			if err == nil {
				err = json.Unmarshal(b, &styr.Relaer)
			}
			if err != nil || len(styr.Relaer) == 0 {
				log.Fatalf("%s: %v", *relaer, err)
			}
		}
		for _, s := range strings.Split(*stun, ",") {
			if s = strings.TrimSpace(s); s != "" {
				styr.Stun = append(styr.Stun, s)
			}
		}
		if *nyckelfil != "" {
			b, err := os.ReadFile(*nyckelfil)
			if err != nil || len(strings.TrimSpace(string(b))) < 32 {
				log.Fatalf("internnyckeln: %v", err)
			}
			styr.Intern = strings.TrimSpace(string(b))
			go func() { log.Fatal(srv(*intern, styr.InternHTTP()).ListenAndServe()) }()
		}
		mux.Handle("/api/nat/", styr.Publik())
	}
	r := server.NyttRela(k, *takt*1000*1000/8)
	r.Registrera(mux)
	if *stunLyssna != "" {
		if err := server.Stun(*stunLyssna); err != nil {
			log.Fatal(err)
		}
	}
	go func() {
		var fore int64
		for range time.Tick(5 * time.Minute) {
			b := r.Byte.Load()
			if b == fore {
				continue
			}
			log.Printf("relä: %d datorer, %.1f Mbit/s i snitt, %d buntar kastade, %d trådar", r.Antal(), float64(b-fore)*8/300e6, r.Kast.Load(), runtime.NumGoroutine())
			fore = b
		}
	}()
	log.Printf("tunnelo-nat på %s", *port)
	log.Fatal(srv(*port, mux).ListenAndServe())
}

func srv(adr string, h http.Handler) *http.Server {
	return &http.Server{Addr: adr, Handler: h, ReadHeaderTimeout: 10 * time.Second, IdleTimeout: 2 * time.Minute, MaxHeaderBytes: 16 << 10}
}
