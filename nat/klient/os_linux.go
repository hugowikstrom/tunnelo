package klient

import (
	"errors"
	"net"
	"net/netip"
	"os"
	"os/exec"

	"github.com/hugowikstrom/tunnelo/nat/delat"
	"github.com/vishvananda/netlink"
	"golang.zx2c4.com/wireguard/tun"
)

// startTips säger hur tjänsten startas.
const startTips = ": sudo systemctl start tunnelo"

func systemSvenska() bool { return false }

const (
	granssnittsnamn = "tunnelo0"
	katalogStandard = "/var/lib/tunnelo"
	enhetsfil       = "/etc/systemd/system/tunnelo.service"
)

func sattAdress(_ tun.Device, namn string, ip netip.Addr) error {
	l, err := netlink.LinkByName(namn)
	if err != nil {
		return err
	}
	a := &netlink.Addr{IPNet: &net.IPNet{IP: ip.AsSlice(), Mask: net.CIDRMask(delat.Nat.Bits(), 32)}}
	if err := netlink.AddrReplace(l, a); err != nil {
		return err
	}
	return netlink.LinkSetUp(l)
}

// Tjänsten får ändra nätverket och /etc. Bara hosts-filen räcker inte: byter ett
// annat program ut den, hamnar den nya utanför undantaget och går inte att skriva.
const enhet = `[Unit]
Description=Tunnelo
Documentation=https://tunnelo.nattviken.com
After=network-online.target
Wants=network-online.target

[Service]
ExecStart=/usr/local/bin/tunnelo tjanst
Restart=always
RestartSec=2
StateDirectory=tunnelo
StateDirectoryMode=0700
RuntimeDirectory=tunnelo
CapabilityBoundingSet=CAP_NET_ADMIN
NoNewPrivileges=true
ProtectSystem=true
ProtectHome=true
PrivateTmp=true
ProtectKernelModules=true
ProtectKernelTunables=true
ProtectControlGroups=true
RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK
MemoryDenyWriteExecute=true
LockPersonality=true
SystemCallFilter=@system-service
SystemCallArchitectures=native
DeviceAllow=/dev/net/tun rw
DevicePolicy=closed

[Install]
WantedBy=multi-user.target
`

func Installera() error {
	if _, err := os.Stat("/run/systemd/system"); err != nil {
		return errors.New("den här datorn använder inte systemd. Kör \"tunnelo tjanst\" som root från ditt eget startskript")
	}
	if err := os.WriteFile(enhetsfil, []byte(enhet), 0644); err != nil {
		return err
	}
	if err := kommando("systemctl", "daemon-reload"); err != nil {
		return err
	}
	if err := kommando("systemctl", "enable", "-q", "tunnelo"); err != nil {
		return err
	}
	return kommando("systemctl", "restart", "tunnelo")
}

func Avinstallera() error {
	kommando("systemctl", "disable", "-q", "--now", "tunnelo")
	os.Remove(enhetsfil)
	os.RemoveAll(katalogStandard)
	return kommando("systemctl", "daemon-reload")
}

func oppnaLank(u string) bool {
	if os.Getenv("DISPLAY") == "" && os.Getenv("WAYLAND_DISPLAY") == "" || os.Getuid() == 0 {
		return false // som root öppnas fel webbläsare
	}
	return exec.Command("xdg-open", u).Start() == nil
}
