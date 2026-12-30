// Package server är styrservern och reläet.
package server

import (
	"crypto/ed25519"
	"crypto/rand"
	"crypto/sha256"
	"database/sql"
	"encoding/binary"
	"errors"
	"fmt"
	"net/netip"
	"strings"
	"time"

	"github.com/hugowikstrom/tunnelo/nat/delat"
	_ "modernc.org/sqlite"
)

// Lager är databasen: konton, enheter och engångsnycklar. Allt annat, som vem
// som är ansluten, finns bara i minnet och byggs upp igen efter en omstart.
type Lager struct{ db *sql.DB }

var errFinnsInte = errors.New("finns inte")

const schema = `
CREATE TABLE IF NOT EXISTS nat(id INTEGER PRIMARY KEY AUTOINCREMENT, konto TEXT NOT NULL UNIQUE, skapad INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS enhet(
  id INTEGER PRIMARY KEY AUTOINCREMENT, nat INTEGER NOT NULL REFERENCES nat(id) ON DELETE CASCADE,
  namn TEXT NOT NULL, os TEXT NOT NULL, version TEXT NOT NULL,
  wg TEXT NOT NULL UNIQUE, sok TEXT NOT NULL UNIQUE, ip INTEGER NOT NULL,
  hemlighet BLOB NOT NULL UNIQUE, skapad INTEGER NOT NULL, sedd INTEGER NOT NULL,
  UNIQUE(nat, ip), UNIQUE(nat, namn));
CREATE TABLE IF NOT EXISTS engang(hash BLOB PRIMARY KEY, nat INTEGER NOT NULL REFERENCES nat(id) ON DELETE CASCADE, ut INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS hemligt(namn TEXT PRIMARY KEY, varde BLOB NOT NULL);`

func OppnaLager(fil string) (*Lager, error) {
	db, err := sql.Open("sqlite", "file:"+fil+"?_pragma=journal_mode(WAL)&_pragma=synchronous(NORMAL)&_pragma=busy_timeout(5000)&_pragma=foreign_keys(1)&_txlock=immediate")
	if err != nil {
		return nil, err
	}
	db.SetMaxOpenConns(8)
	if _, err = db.Exec(schema); err != nil {
		return nil, err
	}
	return &Lager{db}, nil
}

// Signernyckel är styrserverns nyckel för biljetter. Skapas första gången.
func (l *Lager) Signernyckel() (ed25519.PrivateKey, error) {
	fro := make([]byte, ed25519.SeedSize)
	rand.Read(fro)
	if _, err := l.db.Exec(`INSERT OR IGNORE INTO hemligt VALUES('biljett', ?)`, fro); err != nil {
		return nil, err
	}
	if err := l.db.QueryRow(`SELECT varde FROM hemligt WHERE namn='biljett'`).Scan(&fro); err != nil {
		return nil, err
	}
	return ed25519.NewKeyFromSeed(fro), nil
}

func (l *Lager) natFor(tx *sql.Tx, konto string) (id int64, err error) {
	if _, err = tx.Exec(`INSERT OR IGNORE INTO nat(konto, skapad) VALUES(?, ?)`, konto, time.Now().Unix()); err != nil {
		return
	}
	err = tx.QueryRow(`SELECT id FROM nat WHERE konto=?`, konto).Scan(&id)
	return
}

func hasha(s string) []byte { h := sha256.Sum256([]byte(s)); return h[:] }

func tillIP(n uint32) netip.Addr {
	var b [4]byte
	binary.BigEndian.PutUint32(b[:], n)
	return netip.AddrFrom4(b)
}

const maxEnheter = 1000 // per konto

var errFullt = errors.New("kontot har för många enheter")

// LaggTill skapar enheten i kontots nät och ger den en adress och ett ledigt namn.
func (l *Lager) LaggTill(konto string, r delat.Registrering) (natID int64, d delat.Dator, err error) {
	tx, err := l.db.Begin()
	if err != nil {
		return
	}
	defer tx.Rollback()
	if natID, err = l.natFor(tx, konto); err != nil {
		return
	}
	d, err = l.laggTill(tx, natID, r)
	if err == nil {
		err = tx.Commit()
	}
	return
}

func (l *Lager) laggTill(tx *sql.Tx, nat int64, r delat.Registrering) (d delat.Dator, err error) {
	rader, err := tx.Query(`SELECT ip, namn FROM enhet WHERE nat=?`, nat)
	if err != nil {
		return
	}
	ipn, namn := map[uint32]bool{}, map[string]bool{}
	for rader.Next() {
		var i uint32
		var n string
		rader.Scan(&i, &n)
		ipn[i], namn[n] = true, true
	}
	rader.Close()
	if err = rader.Err(); err != nil {
		return
	}
	if len(ipn) >= maxEnheter {
		return d, errFullt
	}
	// Slumpad adress: då får en ny dator nästan aldrig en borttagens gamla.
	bas := delat.Nat.Addr().As4()
	b0 := binary.BigEndian.Uint32(bas[:])
	var ip uint32
	for ip == 0 || ipn[ip] {
		var s [2]byte
		rand.Read(s[:])
		if n := uint32(binary.BigEndian.Uint16(s[:])); n&0xff != 0 && n&0xff != 255 {
			ip = b0 + n
		}
	}
	grund := delat.RentNamn(r.Namn)
	n := grund
	for i := 2; namn[n]; i++ {
		e := fmt.Sprintf("-%d", i)
		n = strings.TrimRight(grund[:min(len(grund), delat.NamnMax-len(e))], "-") + e
	}
	nu := time.Now().Unix()
	s, err := tx.Exec(`INSERT INTO enhet(nat,namn,os,version,wg,sok,ip,hemlighet,skapad,sedd) VALUES(?,?,?,?,?,?,?,?,?,?)`,
		nat, n, kort(r.OS), kort(r.Version), r.WG.String(), r.Sok.String(), ip, hasha(r.Hemlighet), nu, nu)
	if err != nil {
		return
	}
	id, _ := s.LastInsertId()
	return delat.Dator{ID: id, Namn: n, IP: tillIP(ip), OS: kort(r.OS), Version: kort(r.Version), WG: r.WG, Sok: r.Sok}, nil
}

func kort(s string) string {
	ut := ""
	for _, r := range s {
		if r >= ' ' && r < 0x7f && r != '<' && r != '>' && len(ut) < 40 {
			ut += string(r)
		}
	}
	return ut
}

// MedNyckel lägger till en enhet med en engångsnyckel, som därmed är förbrukad.
func (l *Lager) MedNyckel(nyckel string, r delat.Registrering) (nat int64, d delat.Dator, err error) {
	tx, err := l.db.Begin()
	if err != nil {
		return
	}
	defer tx.Rollback()
	err = tx.QueryRow(`DELETE FROM engang WHERE hash=? AND ut>? RETURNING nat`, hasha(nyckel), time.Now().Unix()).Scan(&nat)
	if errors.Is(err, sql.ErrNoRows) {
		return nat, d, errFinnsInte
	}
	if err != nil {
		return
	}
	if d, err = l.laggTill(tx, nat, r); err == nil {
		err = tx.Commit()
	}
	return
}

func (l *Lager) NyNyckel(konto string, giltig time.Duration) (string, error) {
	tx, err := l.db.Begin()
	if err != nil {
		return "", err
	}
	defer tx.Rollback()
	nat, err := l.natFor(tx, konto)
	if err != nil {
		return "", err
	}
	nu := time.Now()
	tx.Exec(`DELETE FROM engang WHERE ut<=?`, nu.Unix())
	var antal int
	tx.QueryRow(`SELECT count(*) FROM engang WHERE nat=?`, nat).Scan(&antal)
	if antal >= 50 {
		return "", errFullt
	}
	n := "tn-" + delat.Hemlig()
	if _, err = tx.Exec(`INSERT INTO engang VALUES(?,?,?)`, hasha(n), nat, nu.Add(giltig).Unix()); err != nil {
		return "", err
	}
	return n, tx.Commit()
}

type rad struct {
	delat.Dator
	nat          int64
	Skapad, Sedd int64
}

const falt = `id,nat,namn,os,version,wg,sok,ip,skapad,sedd`

func skanna(f func(...any) error) (r rad, err error) {
	var wg, sok string
	var ip uint32
	if err = f(&r.ID, &r.nat, &r.Namn, &r.OS, &r.Version, &wg, &sok, &ip, &r.Skapad, &r.Sedd); err != nil {
		return
	}
	r.WG.UnmarshalText([]byte(wg))
	r.Sok.UnmarshalText([]byte(sok))
	r.IP = tillIP(ip)
	return
}

func (l *Lager) MedHemlighet(h string) (r rad, konto string, err error) {
	r, err = skanna(l.db.QueryRow(`SELECT `+falt+` FROM enhet WHERE hemlighet=?`, hasha(h)).Scan)
	if errors.Is(err, sql.ErrNoRows) {
		return r, "", errFinnsInte
	}
	if err == nil {
		err = l.db.QueryRow(`SELECT konto FROM nat WHERE id=?`, r.nat).Scan(&konto)
	}
	return
}

func (l *Lager) INat(nat int64) (ut []rad, err error) {
	rader, err := l.db.Query(`SELECT `+falt+` FROM enhet WHERE nat=? ORDER BY namn`, nat)
	if err != nil {
		return
	}
	defer rader.Close()
	for rader.Next() {
		r, err := skanna(rader.Scan)
		if err != nil {
			return nil, err
		}
		ut = append(ut, r)
	}
	return ut, rader.Err()
}

func (l *Lager) NatID(konto string) (id int64, err error) {
	err = l.db.QueryRow(`SELECT id FROM nat WHERE konto=?`, konto).Scan(&id)
	if errors.Is(err, sql.ErrNoRows) {
		err = errFinnsInte
	}
	return
}

func (l *Lager) Byt(nat, id int64, namn string) error {
	s, err := l.db.Exec(`UPDATE enhet SET namn=? WHERE nat=? AND id=?`, namn, nat, id)
	return enRad(s, err)
}

func (l *Lager) Bort(nat, id int64) error {
	s, err := l.db.Exec(`DELETE FROM enhet WHERE nat=? AND id=?`, nat, id)
	return enRad(s, err)
}

func (l *Lager) BortKonto(nat int64) error {
	_, err := l.db.Exec(`DELETE FROM nat WHERE id=?`, nat)
	return err
}

func (l *Lager) Sedd(id int64, version string) {
	l.db.Exec(`UPDATE enhet SET sedd=?, version=CASE WHEN ?='' THEN version ELSE ? END WHERE id=?`, time.Now().Unix(), version, version, id)
}

func enRad(s sql.Result, err error) error {
	if err != nil {
		return err
	}
	if n, _ := s.RowsAffected(); n == 0 {
		return errFinnsInte
	}
	return nil
}
