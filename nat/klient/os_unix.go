//go:build linux || darwin

package klient

import (
	"context"
	"net"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"syscall"
)

const hostsStandard = "/etc/hosts"

func katalog() (string, error) {
	k := os.Getenv("TUNNELO_KATALOG")
	if k == "" {
		k = katalogStandard
	}
	return k, os.MkdirAll(k, 0700)
}

func uttag() string {
	if s := os.Getenv("TUNNELO_UTTAG"); s != "" {
		return s
	}
	return "/var/run/tunnelo"
}

type lyssnare struct {
	net.Listener
	Full bool
}

// lyssna öppnar två uttag: root får ändra, alla får se status.
func lyssna() (ut []lyssnare, err error) {
	if err := os.MkdirAll(uttag(), 0755); err != nil {
		return nil, err
	}
	for _, x := range []struct {
		namn string
		lage os.FileMode
		full bool
	}{{"styr", 0600, true}, {"status", 0666, false}} {
		f := filepath.Join(uttag(), x.namn)
		os.Remove(f)
		gammal := syscall.Umask(0177)
		l, err := net.Listen("unix", f)
		syscall.Umask(gammal)
		if err == nil {
			err = os.Chmod(f, x.lage)
		}
		if err != nil {
			return nil, err
		}
		ut = append(ut, lyssnare{l, x.full})
	}
	return
}

func ring(ctx context.Context, full bool) (net.Conn, error) {
	n := "status"
	if full {
		n = "styr"
	}
	var d net.Dialer
	return d.DialContext(ctx, "unix", filepath.Join(uttag(), n))
}

func korSomTjanst(f func(context.Context) error) error {
	ctx, av := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer av()
	return f(ctx)
}

func kommando(n string, a ...string) error {
	c := exec.Command(n, a...)
	c.Stdout, c.Stderr = os.Stdout, os.Stderr
	return c.Run()
}
