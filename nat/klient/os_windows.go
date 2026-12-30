package klient

import (
	"context"
	"errors"
	"fmt"
	"log"
	"net"
	"net/netip"
	"os"
	"path/filepath"
	"strings"
	"time"
	"unsafe"

	"github.com/Microsoft/go-winio"
	"github.com/hugowikstrom/tunnelo/nat/delat"
	"golang.org/x/sys/windows"
	"golang.org/x/sys/windows/registry"
	"golang.org/x/sys/windows/svc"
	"golang.org/x/sys/windows/svc/mgr"
	"golang.zx2c4.com/wireguard/tun"
	"golang.zx2c4.com/wireguard/windows/tunnel/winipcfg"
)

const startTips = ": sc start Tunnelo"

func systemSvenska() bool {
	l, err := windows.GetUserPreferredUILanguages(windows.MUI_LANGUAGE_NAME)
	return err == nil && len(l) > 0 && len(l[0]) > 1 && l[0][:2] == "sv"
}

const (
	granssnittsnamn = "Tunnelo"
	tjanstnamn      = "Tunnelo"
	ror             = `\\.\pipe\ProtectedPrefix\Administrators\Tunnelo`
)

var hostsStandard = filepath.Join(os.Getenv("SystemRoot"), `System32\drivers\etc\hosts`)

func datakatalog() string { return filepath.Join(os.Getenv("ProgramData"), "Tunnelo") }

// katalog ger mappen för nycklarna. ProgramData kan läsas av alla, så mappen
// får egna rättigheter: bara systemet och administratörer.
func katalog() (string, error) {
	k := os.Getenv("TUNNELO_KATALOG")
	if k == "" {
		k = datakatalog()
	}
	sd, err := windows.SecurityDescriptorFromString("D:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)")
	if err != nil {
		return "", err
	}
	// Alla får skapa mappar i ProgramData. En som någon annan gjort i förväg kan
	// innehålla deras inställningar, eller vara en länk någon annanstans: flytta undan den.
	if _, err := os.Lstat(k); err == nil && !systemets(k) {
		if err := os.Rename(k, fmt.Sprintf("%s.%d", k, time.Now().UnixNano())); err != nil {
			return "", err
		}
	}
	p, err := windows.UTF16PtrFromString(k)
	if err != nil {
		return "", err
	}
	sa := windows.SecurityAttributes{SecurityDescriptor: sd}
	sa.Length = uint32(unsafe.Sizeof(sa))
	if err := windows.CreateDirectory(p, &sa); err != nil && !errors.Is(err, windows.ERROR_ALREADY_EXISTS) {
		return "", err
	}
	if !systemets(k) {
		return "", errors.New(k + " tillhör någon annan")
	}
	return k, nil
}

// systemets är sant om mappen är en riktig mapp som ägs av systemet eller administratörerna.
func systemets(k string) bool {
	p, err := windows.UTF16PtrFromString(k)
	if err != nil {
		return false
	}
	if a, err := windows.GetFileAttributes(p); err != nil || a&windows.FILE_ATTRIBUTE_REPARSE_POINT != 0 || a&windows.FILE_ATTRIBUTE_DIRECTORY == 0 {
		return false
	}
	sd, err := windows.GetNamedSecurityInfo(k, windows.SE_FILE_OBJECT, windows.OWNER_SECURITY_INFORMATION)
	if err != nil {
		return false
	}
	o, _, err := sd.Owner()
	return err == nil && (o.IsWellKnown(windows.WinLocalSystemSid) || o.IsWellKnown(windows.WinBuiltinAdministratorsSid))
}

type lyssnare struct {
	net.Listener
	Full bool
}

// lyssna låter den som sitter vid datorn ansluta och koppla ner, utan att vara
// administratör. Namnet är skyddat, så inget annat program kan låtsas vara tjänsten.
func lyssna() ([]lyssnare, error) {
	l, err := winio.ListenPipe(ror, &winio.PipeConfig{SecurityDescriptor: "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)"})
	if err != nil {
		return nil, err
	}
	return []lyssnare{{l, true}}, nil
}

func ring(ctx context.Context, _ bool) (net.Conn, error) { return winio.DialPipeContext(ctx, ror) }

func sattAdress(td tun.Device, _ string, ip netip.Addr) error {
	nt, ok := td.(*tun.NativeTun)
	if !ok {
		return errors.New("fel sorts gränssnitt")
	}
	luid := winipcfg.LUID(nt.LUID())
	if err := luid.SetIPAddressesForFamily(windows.AF_INET, []netip.Prefix{netip.PrefixFrom(ip, delat.Nat.Bits())}); err != nil {
		return err
	}
	i, err := luid.IPInterface(windows.AF_INET)
	if err != nil {
		return err
	}
	i.NLMTU, i.UseAutomaticMetric, i.Metric = delat.MTU, false, 5
	i.RouterDiscoveryBehavior = winipcfg.RouterDiscoveryDisabled
	i.DadTransmits = 0
	return i.Set()
}

type hanterare struct {
	f func(context.Context) error
}

func (h hanterare) Execute(_ []string, r <-chan svc.ChangeRequest, s chan<- svc.Status) (bool, uint32) {
	ctx, av := context.WithCancel(context.Background())
	klar := make(chan error, 1)
	go func() { klar <- h.f(ctx) }()
	ok := svc.Status{State: svc.Running, Accepts: svc.AcceptStop | svc.AcceptShutdown}
	s <- ok
	for {
		select {
		case err := <-klar:
			av()
			if err != nil {
				log.Print(err)
				return true, 1
			}
			return false, 0
		case c := <-r:
			switch c.Cmd {
			case svc.Interrogate:
				s <- c.CurrentStatus
			case svc.Stop, svc.Shutdown:
				s <- svc.Status{State: svc.StopPending}
				av()
				select {
				case <-klar:
				case <-time.After(10 * time.Second):
				}
				return false, 0
			}
		}
	}
}

func korSomTjanst(f func(context.Context) error) error {
	som, err := svc.IsWindowsService()
	if err != nil {
		return err
	}
	if !som {
		return f(context.Background())
	}
	if k, err := katalog(); err == nil {
		fil := filepath.Join(k, "logg.txt")
		if i, err := os.Stat(fil); err == nil && i.Size() > 5<<20 {
			os.Rename(fil, fil+".1")
		}
		if u, err := os.OpenFile(fil, os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0600); err == nil {
			log.SetOutput(u)
			log.SetFlags(log.LstdFlags)
		}
	}
	return svc.Run(tjanstnamn, hanterare{f})
}

func Installera() error {
	exe, err := os.Executable()
	if err != nil {
		return err
	}
	if err := iPath(filepath.Dir(exe), true); err != nil {
		log.Printf("PATH: %v", err) // tunnelo går ändå att köra med hela sökvägen
	}
	m, err := mgr.Connect()
	if err != nil {
		return err
	}
	defer m.Disconnect()
	s, err := m.OpenService(tjanstnamn)
	if err != nil {
		s, err = m.CreateService(tjanstnamn, exe, mgr.Config{
			DisplayName: "Tunnelo", Description: "Håller datorn ansluten till ditt Tunnelo-nät.",
			StartType: mgr.StartAutomatic, SidType: windows.SERVICE_SID_TYPE_UNRESTRICTED}, "tjanst")
		if err != nil {
			return err
		}
	}
	defer s.Close()
	s.SetRecoveryActions([]mgr.RecoveryAction{{Type: mgr.ServiceRestart, Delay: 2 * time.Second},
		{Type: mgr.ServiceRestart, Delay: 10 * time.Second}, {Type: mgr.ServiceRestart, Delay: time.Minute}}, 3600)
	s.SetRecoveryActionsOnNonCrashFailures(true)
	if q, err := s.Query(); err == nil && q.State == svc.Running {
		return nil
	}
	return s.Start()
}

// Stoppa stoppar tjänsten, så att installationen kan byta ut filerna.
func Stoppa() error {
	m, err := mgr.Connect()
	if err != nil {
		return err
	}
	defer m.Disconnect()
	s, err := m.OpenService(tjanstnamn)
	if err != nil {
		return nil
	}
	defer s.Close()
	s.Control(svc.Stop)
	for range 60 {
		if q, err := s.Query(); err != nil || q.State == svc.Stopped {
			return nil
		}
		time.Sleep(250 * time.Millisecond)
	}
	return errors.New("tjänsten stannade inte")
}

func Avinstallera() error {
	if exe, err := os.Executable(); err == nil {
		iPath(filepath.Dir(exe), false)
	}
	if err := Stoppa(); err != nil {
		return err
	}
	m, err := mgr.Connect()
	if err != nil {
		return err
	}
	defer m.Disconnect()
	if s, err := m.OpenService(tjanstnamn); err == nil {
		s.Delete()
		s.Close()
	}
	return os.RemoveAll(datakatalog())
}

func oppnaLank(u string) bool {
	p, err := windows.UTF16PtrFromString(u)
	if err != nil {
		return false
	}
	return windows.ShellExecute(0, windows.StringToUTF16Ptr("open"), p, nil, nil, windows.SW_SHOWNORMAL) == nil
}

// iPath lägger till eller tar bort mappen i datorns PATH, utan att röra resten.
func iPath(mapp string, med bool) error {
	k, err := registry.OpenKey(registry.LOCAL_MACHINE, `SYSTEM\CurrentControlSet\Control\Session Manager\Environment`, registry.QUERY_VALUE|registry.SET_VALUE)
	if err != nil {
		return err
	}
	defer k.Close()
	gammal, typ, err := k.GetStringValue("Path")
	if err != nil {
		return err
	}
	var ut []string
	for _, d := range strings.Split(gammal, ";") {
		if !strings.EqualFold(strings.TrimSuffix(d, `\`), mapp) {
			ut = append(ut, d)
		}
	}
	if med {
		if ut[len(ut)-1] == "" {
			ut = ut[:len(ut)-1]
		}
		ut = append(ut, mapp)
	}
	ny := strings.Join(ut, ";")
	if ny == gammal {
		return nil
	}
	if typ == registry.EXPAND_SZ {
		err = k.SetExpandStringValue("Path", ny)
	} else {
		err = k.SetStringValue("Path", ny)
	}
	if err != nil {
		return err
	}
	// Säg till Utforskaren, så att nya terminaler ser ändringen.
	miljo, _ := windows.UTF16PtrFromString("Environment")
	windows.NewLazySystemDLL("user32.dll").NewProc("SendMessageTimeoutW").Call(0xffff, 0x1a, 0, uintptr(unsafe.Pointer(miljo)), 2, 1000, 0)
	return nil
}
