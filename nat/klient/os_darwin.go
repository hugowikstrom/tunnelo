package klient

import (
	"net/netip"
	"os"
	"os/exec"

	"github.com/hugowikstrom/tunnelo/nat/delat"
	"golang.zx2c4.com/wireguard/tun"
)

const startTips = ": sudo launchctl kickstart system/com.nattviken.tunnelo"

func systemSvenska() bool {
	b, _ := exec.Command("defaults", "read", "-g", "AppleLocale").Output()
	return len(b) > 1 && string(b[:2]) == "sv"
}

const (
	granssnittsnamn = "utun"
	katalogStandard = "/Library/Application Support/Tunnelo"
	enhetsfil       = "/Library/LaunchDaemons/com.nattviken.tunnelo.plist"
)

func sattAdress(_ tun.Device, namn string, ip netip.Addr) error {
	if err := kommando("/sbin/ifconfig", namn, "inet", ip.String(), ip.String(), "netmask", "255.255.255.255", "up"); err != nil {
		return err
	}
	return kommando("/sbin/route", "-q", "-n", "add", "-inet", delat.Nat.String(), "-interface", namn)
}

const enhet = `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>com.nattviken.tunnelo</string>
<key>ProgramArguments</key><array><string>/Library/PrivilegedHelperTools/tunnelo</string><string>tjanst</string></array>
<key>RunAtLoad</key><true/>
<key>KeepAlive</key><true/>
<key>StandardErrorPath</key><string>/var/log/tunnelo.log</string>
</dict></plist>
`

func Installera() error {
	exec.Command("launchctl", "bootout", "system", enhetsfil).Run()
	if err := os.WriteFile(enhetsfil, []byte(enhet), 0644); err != nil {
		return err
	}
	return kommando("launchctl", "bootstrap", "system", enhetsfil)
}

func Avinstallera() error {
	exec.Command("launchctl", "bootout", "system", enhetsfil).Run()
	os.Remove(enhetsfil)
	return os.RemoveAll(katalogStandard)
}

func oppnaLank(u string) bool {
	c := exec.Command("open", u)
	if s := os.Getenv("SUDO_USER"); s != "" && os.Getuid() == 0 {
		c = exec.Command("sudo", "-u", s, "open", u)
	}
	return c.Run() == nil
}
