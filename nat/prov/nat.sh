#!/usr/bin/env bash
# Provar nätet med datorer bakom NAT, i egna nätverksnamnrum. Kräver root.
# Rör varken serverns nät, dess hosts-fil eller driftens databas.
#   sudo prov/nat.sh KLIENT SERVER
set -u
for x in nft tc conntrack iperf3 curl; do command -v $x >/dev/null || { echo "saknar $x"; exit 1; }; done
K=$(realpath "$1"); S=$(realpath "$2"); D=$(mktemp -d); P=tnprov; fel=0
stada(){ for n in $(ip netns list | awk '{print $1}' | grep "^$P-"); do ip netns pids "$n" | xargs -r kill -9; ip netns del "$n"; done 2>/dev/null; [ "${BEHALL:-}" ] && echo "loggar i $D" || rm -rf "$D"; }
trap stada EXIT
stada 2>/dev/null; mkdir -p "$D"
i(){ ip netns exec "$P-$1" "${@:2}"; }
ny(){ ip netns add "$P-$1"; i "$1" ip link set lo up; }
kabel(){ ip link add "x$1$2" netns "$P-$1" type veth peer name "x$2$1" netns "$P-$2"; i "$1" ip link set "x$1$2" up; i "$2" ip link set "x$2$1" up; }
prova(){ if [ "$2" = "$3" ]; then echo "  ok   $1"; else echo "  FEL  $1: fick '$2', väntade '$3'"; fel=1; fi; }

# Internet är en brygga. Servern står direkt på den, a b c bakom var sin router.
ny net; i net ip link add br0 type bridge; i net ip link set br0 up
publik(){ kabel "$1" net; i net ip link set "xnet$1" master br0; i "$1" ip addr add "203.0.113.$2/24" dev "x$1net"; }
ny s; publik s 1; ny s2; publik s2 2
n=10
for h in a b c; do n=$((n+1))
  ny "r$h"; publik "r$h" $n; ny $h; kabel $h "r$h"
  i "r$h" ip addr add 192.168.$n.1/24 dev "xr$h$h"; i $h ip addr add 192.168.$n.2/24 dev "x${h}r$h"
  i $h ip route add default via 192.168.$n.1
  i "r$h" sysctl -qw net.ipv4.ip_forward=1
done
router(){ # NAT som släpper in svar men inget annat. $2 = random gör den svår
  i "r$1" nft -f - <<N
flush ruleset
table ip t {
 chain p { type nat hook postrouting priority 100; oifname "xr$1net" masquerade ${2:-}; }
 chain f { type filter hook forward priority 0; policy drop; ${3:-} ct state established,related accept; iifname "xr$1$1" accept; }
 chain i { type filter hook input priority 0; policy drop; ct state established,related accept; iifname != "xr$1net" accept; }
}
N
  [ $? = 0 ] || { echo "routern gick inte att sätta upp"; exit 1; }
  i "r$1" conntrack -F >/dev/null 2>&1; }
router a; router b; router c

head -c 32 /dev/urandom | base64 > "$D/intern"
# Utan funktionen i: då är $! servern själv och inte ett skal runt den.
server(){ ip netns exec $P-s "$S" --lyssna 203.0.113.1:80 --intern 127.0.0.1:81 --db "$D/nat.db" --adress http://203.0.113.1 --internnyckel "$D/intern" \
  --stun 203.0.113.1:3478 --stun-servrar 203.0.113.1:3478,203.0.113.1:3479 --takt 1000 "$@" >>"$D/server.log" 2>&1 & SP=$!; }
i s sysctl -qw net.ipv4.ip_unprivileged_port_start=0
# Andra STUN-porten: samma server, så att en svår NAT syns.
i s nft 'add table ip t; add chain ip t p { type nat hook prerouting priority -100; }; add rule ip t p udp dport 3479 redirect to :3478'
server
api(){ i s curl -s -H "Authorization: Bearer $(cat "$D/intern")" "${@:2}" "http://127.0.0.1:81/$1"; }
export LANG=sv_SE.UTF-8
k(){ i "$1" env TUNNELO_KATALOG="$D/$1" TUNNELO_UTTAG="$D/$1/u" TUNNELO_HOSTS="$D/$1.hosts" TUNNELO_SERVER=http://203.0.113.1 "$K" "${@:2}"; }
tjanst(){ k "$1" tjanst >>"$D/$1.log" 2>&1 & }
for h in a b c; do echo "127.0.0.1 localhost" > "$D/$h.hosts"; tjanst $h; done
sleep 1
vag(){ k "$1" status --json | python3 -c 'import json,sys
d=[x for x in json.load(sys.stdin)["datorer"] if x["namn"]==sys.argv[1]]
print("borta" if not d else "direkt" if d[0].get("direkt") else "relä")' "$2"; }
vanta(){ for _ in $(seq "${4:-15}"); do [ "$(vag "$1" "$2")" = "$3" ] && break; i "$1" ping -c1 -W1 "$(ipav "$2")" >/dev/null; sleep .5; done; vag "$1" "$2"; }
ipav(){ awk -v n="$1.tunnelo" '$2==n{print $1}' "$D"/a.hosts "$D"/b.hosts "$D"/c.hosts | head -1; }
far(){ i "$1" ping -c3 -i.2 -W2 "$2" >/dev/null 2>&1 && echo ja || echo nej; }

echo "1. In i nätet"
# Avbryt och börja om: samma länk ska gälla.
timeout 1 env TUNNELO_KATALOG="$D/a" TUNNELO_UTTAG="$D/a/u" "$K" up --namn Anna >/dev/null 2>&1
k a up --namn Anna > "$D/a.upp" 2>&1 & U=$!
sleep 1; prova "länken syns inte för andra på datorn" "$(k a status | grep -c 'anslut/')" 0
 kod=$(grep -o '[A-Z0-9]\{4\}-[A-Z0-9]\{4\}' "$D/a.upp" | head -1)
prova "koden visar rätt dator" "$(api "vantar?konto=x&kod=$kod" | python3 -c 'import json,sys;print(json.load(sys.stdin)["namn"])')" anna
api godkann -d "konto=h@x&kod=$kod" >/dev/null; wait $U; prova "godkänd i webbläsaren" $? 0
prova "samma kod går inte igen" "$(api godkann -d "konto=h@x&kod=$kod" -o /dev/null -w '%{http_code}')" 404
nyckel(){ api nyckel -d "konto=$1" | python3 -c 'import json,sys;print(json.load(sys.stdin)["nyckel"])'; }
N=$(nyckel h@x); k b up --namn bo --nyckel "$N" >/dev/null; prova "engångsnyckel" $? 0
k c up --namn cia --nyckel "$N" >/dev/null 2>&1; prova "engångsnyckeln är förbrukad" $? 1
k c up --namn cia --nyckel "$(nyckel annan@x)" >/dev/null; prova "annat konto" $? 0
sleep .5
prova "a ser b men inte c" "$(k a status --json | python3 -c 'import json,sys;print(*[x["namn"] for x in json.load(sys.stdin)["datorer"]])')" bo
A=$(ipav anna) B=$(ipav bo) C=$(ipav cia)

echo "2. Direkt genom två routrar"
prova "a når b" "$(far a "$B")" ja
prova "b når a" "$(far b "$A")" ja
prova "vägen" "$(vanta a bo direkt)" direkt
prova "a når inte c på ett annat konto" "$(far a "$C")" nej
i b iperf3 -s -D -B "$B" >/dev/null 2>&1; sleep .3
matt(){ i a iperf3 -c "$B" -t 3 -J 2>/dev/null | python3 -c 'import json,sys;print(round(json.load(sys.stdin)["end"]["sum_received"]["bits_per_second"]/1e6))'; }
echo "       fart direkt: $(matt) Mbit/s"

echo "3. Styrservern går ner"
stoppa(){ kill $SP; wait $SP 2>/dev/null; [ "$(i a curl -s -m2 -o /dev/null -w '%{http_code}' http://203.0.113.1/api/nat/rela/ping)" = 000 ] && echo ja || echo nej; }
prova "servern är nere" "$(stoppa)" ja; sleep 1; prova "nätet finns kvar" "$(far a "$B")" ja
server; for _ in $(seq 20); do k a status --json | grep -q '"fel"' || break; sleep .5; done; prova "tillbaka" "$(k a status --json | python3 -c 'import json,sys;print(json.load(sys.stdin).get("fel","inget"))')" inget

echo "4. UDP stängs mitt i"
router b "" 'ip protocol udp drop;'; i ra conntrack -F 2>/dev/null
prova "växlar till relä" "$(vanta a bo relä 30)" relä
prova "a når b" "$(far a "$B")" ja
echo "       fart via relä: $(matt) Mbit/s"
router b; prova "tillbaka till direkt" "$(vanta a bo direkt 40)" direkt

echo "5. Svår NAT på båda sidor"
router a random; router b random
i a pkill -9 -f "$K tjanst" ; i b pkill -9 -f "$K tjanst"; sleep .5; tjanst a; tjanst b; sleep 3
prova "a når b" "$(far a "$B")" ja; sleep 4
prova "vägen" "$(vag a bo)" relä
prova "märker att den är svår" "$(k a status --json | grep -c svar_nat)" 1

echo "6. Två reläer, var sitt närmaste"
ip netns exec $P-s2 "$S" --bara-rela --nyckel "$("$S" --visa-nyckel --db "$D/nat.db")" --lyssna 203.0.113.2:80 >>"$D/rela2.log" 2>&1 &
echo '[{"id":"ett","url":"http://203.0.113.1"},{"id":"tva","url":"http://203.0.113.2"}]' > "$D/relaer.json"
langt(){ i "r$1" tc qdisc add dev "xr$1net" root handle 1: prio; i "r$1" tc qdisc add dev "xr$1net" parent 1:3 netem delay 60ms
  i "r$1" tc filter add dev "xr$1net" parent 1: protocol ip prio 1 u32 match ip dst "$2/32" flowid 1:3; }
langt a 203.0.113.2; langt b 203.0.113.1
prova "servern är nere" "$(stoppa)" ja; server --relaer "$D/relaer.json"
hem(){ api 'enheter?konto=h@x' | python3 -c 'import json,sys;print({x["namn"]:x.get("rela") for x in json.load(sys.stdin)})' 2>/dev/null; }
for _ in $(seq 24); do [ "$(hem)" = "{'anna': 'ett', 'bo': 'tva'}" ] && break; sleep .5; done
prova "hemreläerna" "$(hem)" "{'anna': 'ett', 'bo': 'tva'}"
prova "a når b" "$(far a "$B")" ja; prova "b når a" "$(far b "$A")" ja
prova "vägen" "$(vag a bo)" relä

echo "7. Byt namn och ta bort"
id=$(api 'enheter?konto=h@x' -G | python3 -c 'import json,sys;print([x["id"] for x in json.load(sys.stdin) if x["namn"]=="bo"][0])')
prova "fel konto får inte ta bort" "$(api bort -d "konto=annan@x&id=$id" -o /dev/null -w '%{http_code}')" 404
api byt -d "konto=h@x&id=$id&namn=Boö server" >/dev/null; sleep .6
prova "nytt namn hos a" "$(grep -c 'boo-server.tunnelo' "$D/a.hosts")" 1
api bort -d "konto=h@x&id=$id" >/dev/null; sleep 1
prova "b är ute" "$(far a "$B")" nej
prova "b vet om det" "$(k b status --json | python3 -c 'import json,sys;print(json.load(sys.stdin)["lage"])')" utloggad
prova "a glömde namnet" "$(grep -c boo "$D/a.hosts")" 0
k a down >/dev/null; prova "hosts-filen är återställd" "$(cat "$D/a.hosts")" "127.0.0.1 localhost"
prova "inga kraschar" "$(cat "$D"/*.log | grep -c 'panic\|DATA RACE')" 0
[ $fel = 0 ] && echo "allt gick bra" || { echo; tail -n 15 "$D"/*.log; }
exit $fel
