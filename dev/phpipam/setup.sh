#!/usr/bin/env bash
# Start a throwaway phpIPAM at https://localhost:8443 with the API enabled and sample data.
#
#   ./setup.sh            start and seed
#   docker compose down -v   remove it again
#
# Afterwards:
#   PHPIPAM_PASSWORD='Secret123!' phpipam login lab --url https://localhost:8443 \
#     --app-id tui --user Admin --ca-file "$PWD/tls/ca.crt"
#
# Test-only credentials; never expose this instance.
set -euo pipefail
cd "$(dirname "$0")"

PASSWORD='Secret123!'
sql() { docker compose exec -T db mariadb -uroot -prootpw "$@"; }

# Private CA plus a localhost server certificate signed by it.
if [ ! -f tls/server.crt ]; then
  mkdir -p tls
  openssl req -x509 -newkey rsa:2048 -nodes -days 30 -keyout tls/ca.key -out tls/ca.crt -subj "/CN=phpipam-cli test CA" 2>/dev/null
  openssl req -newkey rsa:2048 -nodes -keyout tls/server.key -out tls/server.csr -subj "/CN=localhost" 2>/dev/null
  printf "subjectAltName=DNS:localhost,IP:127.0.0.1\n" > tls/ext.cnf
  openssl x509 -req -in tls/server.csr -CA tls/ca.crt -CAkey tls/ca.key -CAcreateserial -out tls/server.crt -days 30 -extfile tls/ext.cnf 2>/dev/null
  chmod 644 tls/server.key
fi

docker compose up -d
echo "waiting for MariaDB..."
until sql -e "select 1" >/dev/null 2>&1; do sleep 1; done

if ! sql -e "use phpipam" >/dev/null 2>&1; then
  sql -e "CREATE DATABASE phpipam; CREATE USER 'phpipam'@'%' IDENTIFIED BY 'phpipampw'; GRANT ALL ON phpipam.* TO 'phpipam'@'%';"
  docker compose exec -T web cat /phpipam/db/SCHEMA.sql | sql phpipam
  HASH=$(docker compose exec -T web php -r 'echo crypt($argv[1], "\$6\$rounds=3000\$".bin2hex(random_bytes(8))."\$");' "$PASSWORD")
  # API apps: tui (read-only), tuirw (read-write, used for seeding), both "SSL with token".
  sql phpipam -e "UPDATE users SET password='$HASH', passChange='No' WHERE id=1;
    UPDATE settings SET api=1;
    INSERT INTO api (app_id, app_code, app_permissions, app_security, app_comment) VALUES
      ('tui', '', 1, 'ssl_token', 'phpipam-cli read-only'),
      ('tuirw', '', 2, 'ssl_token', 'phpipam-cli seeding');"
  SEED=1
fi

B=https://localhost:8443/api/tuirw
C=(--cacert tls/ca.crt -sf)
echo "waiting for phpIPAM..."
until curl "${C[@]}" -o /dev/null -X POST -u "Admin:$PASSWORD" "$B/user/"; do sleep 1; done

if [ "${SEED:-0}" = 1 ]; then
  T=$(curl "${C[@]}" -X POST -u "Admin:$PASSWORD" "$B/user/" | sed -E 's/.*"token":"([^"]+)".*/\1/')
  post() { curl "${C[@]}" -X POST -H "token: $T" -H 'Content-Type: application/json' -d "$2" "$B/$1/" >/dev/null; }
  # The schema already ships sections Customers (1) and IPv6 (2) with a few subnets and VLANs.
  post sections '{"name":"Datacenter","description":"Main DC"}'                                # 3
  post sections '{"name":"Branch Offices","description":"WAN sites"}'                          # 4
  post vlan '{"name":"servers","number":110,"domainId":1}'                                     # vlanId 3
  post vlan '{"name":"users","number":220,"domainId":1}'                                       # vlanId 4
  post subnets '{"subnet":"10.10.0.0","mask":16,"sectionId":3,"description":"DC supernet"}'   # 7
  post subnets '{"subnet":"10.20.0.0","mask":24,"sectionId":4,"vlanId":4,"description":"Branch A users"}' # 8
  post subnets '{"subnet":"2001:db8:10::","mask":64,"sectionId":3,"description":"DC v6"}'     # 9
  post folders '{"description":"Lab folder","sectionId":4,"isFolder":1}'                       # 10
  post subnets '{"subnet":"10.10.1.0","mask":24,"sectionId":3,"masterSubnetId":7,"vlanId":3,"description":"Server LAN"}' # 11
  # The same IP in two sections, so `ip find` returns two hits.
  post addresses '{"subnetId":3,"ip":"10.10.1.10","hostname":"web01.dc","mac":"00:11:22:33:44:55","description":"web server"}'
  post addresses '{"subnetId":11,"ip":"10.10.1.10","hostname":"web01.dc","mac":"00:11:22:33:44:56"}'
  post addresses '{"subnetId":3,"ip":"10.10.1.11","hostname":"db01.dc","description":"database"}'
  post addresses '{"subnetId":9,"ip":"2001:db8:10::10","hostname":"web01.dc"}'
  post addresses '{"subnetId":8,"ip":"10.20.0.5","hostname":"printer"}'
  # phpIPAM locations (physical sites): subnets point at one, and an address can override it.
  patch() { curl "${C[@]}" -X PATCH -H "token: $T" -H 'Content-Type: application/json' -d "$2" "$B/$1/" >/dev/null; }
  post tools/locations '{"name":"Amsterdam DC","description":"AMS1","address":"Science Park 1"}'  # 1
  post tools/locations '{"name":"Branch Utrecht"}'                                                # 2
  for id in 7 9 11; do patch "subnets/$id" '{"location":1}'; done
  patch subnets/8 '{"location":2}'
  patch addresses/11 '{"location":2}'   # 10.10.1.10 in Customers, whose subnet has no location
  # For the TUI dashboard: a nearly full pool (13 of 14 hosts, "hot"), a fuller /29, and a few
  # edits so "recently edited" has entries (phpIPAM only sets editDate on update).
  post subnets '{"subnet":"10.20.1.0","mask":28,"sectionId":4,"location":2,"description":"VPN pool"}' # 12
  post subnets '{"subnet":"10.10.3.0","mask":29,"sectionId":3,"masterSubnetId":7,"location":1,"description":"OOB mgmt"}' # 13
  for i in $(seq 1 13); do post addresses "{\"subnetId\":12,\"ip\":\"10.20.1.$i\",\"hostname\":\"vpn-$i\",\"tag\":4}"; done
  for i in 1 2 3 4 5; do post addresses "{\"subnetId\":13,\"ip\":\"10.10.3.$i\",\"hostname\":\"oob-$i.dc\",\"owner\":\"netops\"}"; done
  patch addresses/13 '{"owner":"dba","description":"primary database"}'
  patch addresses/15 '{"tag":1,"description":"printer, unplugged"}'
fi

echo "phpIPAM is up at https://localhost:8443 (user Admin, password $PASSWORD, API app 'tui')."
echo "CA certificate: $PWD/tls/ca.crt"
