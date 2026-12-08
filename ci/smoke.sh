#!/usr/bin/env bash
set -Eeuo pipefail

DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
BASE=${PUBLIC_URL:-http://127.0.0.1:3000}
KEY=${API_KEY:-smoketestkey123}
LIB=${LIBRARY_PATH:-/tmp/kopen-smoke/library}
COVERS=${COVER_CACHE_DIR:-/tmp/kopen-smoke/covers}
BIN=${BIN:-./target/release/kopen}

WORK=$(mktemp -d)
LOG=$WORK/server.log
HDRS=$WORK/headers.txt
checks=0

rm -rf "$LIB" "$COVERS"
mkdir -p "$LIB" "$COVERS"

export API_KEY=$KEY
export PUBLIC_URL=$BASE
export LIBRARY_PATH=$LIB
export COVER_CACHE_DIR=$COVERS
export RUST_LOG=${RUST_LOG:-info}

section() { printf '\n%s\n' "$1"; }
say() { printf '  ok   %-24s %s\n' "$1" "$2"; }

dump() {
    trap - ERR
    set +e
    {
        echo "--- last 40 log lines ---"
        tail -40 "$LOG" 2>/dev/null
    } >&2
}

fail() {
    echo "::error title=smoke::$1" >&2
    dump
    exit 1
}

trap 'code=$?; echo "::error title=smoke::failure at line $LINENO (exit $code): $BASH_COMMAND" >&2; dump; exit $code' ERR

check() {
    local name=$1 got=$2 want=$3
    [ "$got" = "$want" ] || fail "$name: wanted '$want', got '$got'"
    checks=$((checks + 1))
    say "$name" "$got"
}

json() {
    local name=$1 payload=$2 filter=$3 want=${4:-true} got
    got=$(printf '%s' "$payload" | jq -r "$filter") || fail "$name: jq rejected the filter '$filter'"
    check "$name" "$got" "$want"
}

grab() {
    local name=$1 payload=$2 filter=$3 got
    got=$(printf '%s' "$payload" | jq -r "$filter") || fail "$name: jq rejected the filter '$filter'"
    if [ "$got" = "null" ] || [ -z "$got" ]; then
        fail "$name: missing in the payload"
    fi
    printf -v "$name" '%s' "$got"
}

status() { curl -s -o /dev/null -w '%{http_code}' "$@"; }
api() { printf '%s/%s%s' "$BASE" "$KEY" "$1"; }

header() {
    local name=$1 url=$2
    shift 2
    curl -s -o /dev/null -D - "$@" "$url" | tr -d '\r' |
        awk -v key="$name" 'tolower($1) == (key ":") { print $2 }'
}

header_value() {
    local name=$1 url=$2
    shift 2
    curl -s -o /dev/null -D - "$@" "$url" | tr -d '\r' |
        awk -v key="$name" 'tolower($1) == (key ":") { $1 = ""; sub(/^ /, ""); print; exit }'
}

dims() {
    python3 - "$1" <<'PY'
import struct
import sys
import urllib.request

data = urllib.request.urlopen(sys.argv[1]).read()
i = 2
while i < len(data) - 9:
    if data[i] != 0xFF:
        i += 1
        continue
    marker = data[i + 1]
    if marker in (0xC0, 0xC1, 0xC2, 0xC3):
        height, width = struct.unpack(">HH", data[i + 5:i + 9])
        print(f"{width}x{height}")
        break
    if marker in (0xD8, 0xD9) or 0xD0 <= marker <= 0xD7:
        i += 2
        continue
    i += 2 + struct.unpack(">H", data[i + 2:i + 4])[0]
PY
}

read_dims() {
    local name=$1 url=$2 got
    got=$(dims "$url") || fail "$name: cannot decode $url"
    printf -v "$name" '%s' "$got"
}

section "fixtures"
python3 "$DIR/fixtures.py" "$LIB"
python3 "$DIR/fixtures.py" --manga "$WORK/manga"

mkdir -p "$LIB/.kopen-trash/1000"
printf old > "$COVERS/old-149x223.jpg"
printf fresh > "$COVERS/fresh-149x223.jpg"
printf gone > "$LIB/.kopen-trash/gone.epub"
printf keep > "$LIB/.kopen-trash/keep.epub"
printf legacy > "$LIB/.kopen-trash/1000/legacy.epub"
touch -d '60 days ago' "$COVERS/old-149x223.jpg" "$LIB/.kopen-trash/gone.epub" "$LIB/.kopen-trash/1000/legacy.epub"

cat > "$WORK/kcc-c2e" <<'STUB'
#!/bin/sh
out=""
input=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        -h) echo "usage: kcc-c2e (stub)"; exit 0 ;;
        -o) out=$2; shift ;;
        --) shift; input=$1; shift; break ;;
    esac
    shift
done
case "$input" in
    *fail*) echo "stub refuses $input" >&2; exit 1 ;;
esac
[ -n "$out" ] || { echo "stub: no -o" >&2; exit 2; }
cp "$STUB_EPUB" "$out"
STUB
chmod +x "$WORK/kcc-c2e"
export KCC_BIN="$WORK/kcc-c2e"
export STUB_EPUB="$WORK/manga/stub/Fire Punch v03.epub"

section "startup"
"$BIN" >"$LOG" 2>&1 &
server=$!
trap 'kill "$server" 2>/dev/null' EXIT

for _ in $(seq 1 30); do
    [ "$(status "$BASE/")" != "000" ] && break
    kill -0 "$server" 2>/dev/null || fail "server exited before answering"
    sleep 1
done
[ "$(status "$BASE/")" != "000" ] || fail "server never answered on $BASE"
say "server" "up"

for _ in $(seq 1 30); do
    grep -q "loaded " "$LOG" && grep -q "kcc: " "$LOG" && break
    sleep 1
done

if "$BIN" --health; then
    say "health flag" "0"
else
    fail "--health exited non-zero while the server was up"
fi

version=$("$BIN" --version)
[[ $version =~ ^kopen\ [0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "version: unexpected '$version'"
say "version" "$version"
grep -q "says hello" "$LOG" || fail "startup log has no hello line"
grep -q "kcc: found" "$LOG" || fail "startup log does not report kcc as found"
grep -q "loaded 5 books from .* (0 unreadable, 1 not synced: cbz 1)" "$LOG" ||
    fail "the scan does not count the files it cannot sync"

section "retention"
for _ in $(seq 1 20); do
    grep -q "trash entr" "$LOG" && break
    sleep 1
done
grep -q "retention: covers after 30 days, trash after 30 days" "$LOG" ||
    fail "the sweep does not say what its policy is"
[ ! -f "$COVERS/old-149x223.jpg" ] || fail "an expired cover survived the sweep"
[ ! -f "$LIB/.kopen-trash/gone.epub" ] || fail "an expired trash entry survived the sweep"
[ ! -d "$LIB/.kopen-trash/1000" ] || fail "an expired trash directory survived the sweep"
[ -f "$COVERS/fresh-149x223.jpg" ] || fail "the sweep removed a fresh cover"
[ -f "$LIB/.kopen-trash/keep.epub" ] || fail "the sweep removed a fresh trash entry"
say "retention" "expired removed, fresh kept"

section "auth"
check "without key" "$(status "$BASE/kobo/v1/user/profile")" 404
check "wrong password" "$(status "$BASE/not-the-key/kobo/v1/user/profile")" 404
check "right password" "$(status "$(api /kobo/v1/user/profile)")" 200
check "doubled v1" "$(status "$(api /kobo/v1/v1/initialization)")" 404
check "download without key" "$(status "$BASE/download/x/EPUB/y.epub")" 404

section "sync"
sync=$(curl -s -D "$HDRS" "$(api /kobo/v1/library/sync)")

book() { printf '%s' "$sync" | jq --arg title "$1" '.[] | select(.NewEntitlement.BookMetadata.Title == $title)'; }

json "books" "$sync" 'length' 5
json "distinct ids" "$sync" '[.[].NewEntitlement.BookEntitlement.Id] | unique | length' 5
json "complete" "$sync" \
    '[.[] | select((.NewEntitlement.BookEntitlement.Id | type) != "string" or (.NewEntitlement.BookMetadata.Title | type) != "string" or (.NewEntitlement.BookMetadata.DownloadUrls | length) == 0)] | length' 0

blame=$(book "BLAME! Master Edition v01")
json "timestamp" "$blame" \
    '.NewEntitlement.BookEntitlement.Created | test("^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z$")'
json "series name" "$blame" '.NewEntitlement.BookMetadata.Series.Name' "BLAME! Master Edition"
json "series number" "$blame" '.NewEntitlement.BookMetadata.Series.Number == 1'
json "series number float" "$blame" '.NewEntitlement.BookMetadata.Series.NumberFloat == 1'
json "series id" "$blame" \
    '.NewEntitlement.BookMetadata.Series.Id | test("^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")'
json "kepub format" "$blame" '.NewEntitlement.BookMetadata.DownloadUrls | map(.Format) | join(",")' KEPUB

section "series"
fixed=$(book "Oshi no Ko v01")
json "fixed layout" "$fixed" '.NewEntitlement.BookMetadata.DownloadUrls | map(.Format) | join(",")' EPUB3FL
json "series from title" "$fixed" '.NewEntitlement.BookMetadata.Series.Name' "Oshi no Ko"

babel=$(book "Babel")
json "no series" "$babel" '.NewEntitlement.BookMetadata | has("Series") == false'
json "epub formats" "$babel" '.NewEntitlement.BookMetadata.DownloadUrls | map(.Format) | join(",")' "EPUB3,EPUB"

section "transport"
check "gzip" "$(header content-encoding "$(api /kobo/v1/library/sync)" -H 'Accept-Encoding: gzip')" gzip
json "gzip body" "$(curl -s --compressed "$(api /kobo/v1/library/sync)")" 'length' 5
check "sync no-store" "$(header cache-control "$(api /kobo/v1/library/sync)")" no-store

token=$(tr -d '\r' < "$HDRS" | awk 'tolower($1) == "x-kobo-synctoken:" { print $2 }')
[ -n "$token" ] || fail "sync: no x-kobo-synctoken header"
say "synctoken" "$token"
json "incremental sync" "$(curl -s -H "x-kobo-synctoken: $token" "$(api /kobo/v1/library/sync)")" 'length' 0
json "unknown token" "$(curl -s -H 'x-kobo-synctoken: nonsense' "$(api /kobo/v1/library/sync)")" 'length' 5

section "covers"
grab book_id "$blame" '.NewEntitlement.BookEntitlement.Id'
grab url "$blame" '.NewEntitlement.BookMetadata.DownloadUrls[0].Url'

check "metadata" "$(status "$(api /kobo/v1/library/$book_id/metadata)")" 200
check "state" "$(status "$(api /kobo/v1/library/$book_id/state)")" 200
check "cover" "$(status "$(api "/covers/$book_id/149/223/false/image.jpg")")" 200
check "cover type" "$(header content-type "$(api "/covers/$book_id/149/223/false/image.jpg")")" image/jpeg

read_dims thumb "$(api "/covers/$book_id/149/223/70/False/image.jpg")"
case $thumb in
    148x223 | 149x223) say "cover thumb" "$thumb" ;;
    *) fail "cover thumb: unexpected $thumb" ;;
esac

read_dims large "$(api "/covers/$book_id/1264/1680/80/False/image.jpg")"
check "cover large" "$large" 800x1200
for cover_size in 149x223 355x530 1264x1680; do
    [ -f "$COVERS/$book_id-$cover_size.jpg" ] || fail "the $cover_size cover of the tested book is not cached"
done
say "covers cached" "3 sizes"

section "downloads"
check "download" "$(status "$url")" 200
check "download type" "$(header content-type "$url")" application/x-kobo-epub+zip
check "download disposition" "$(header_value content-disposition "$url")" 'attachment; filename="BLAME!_Master_Edition_v01.kepub.epub"' 
check "download nosniff" "$(header x-content-type-options "$url")" nosniff
check "download cache" "$(header cache-control "$url")" no-store
check "accept ranges" "$(header accept-ranges "$url")" bytes

grab size "$blame" '.NewEntitlement.BookMetadata.DownloadUrls[0].Size'

check "range status" "$(status -r 5000-5999 "$url")" 206
check "range length" "$(curl -s -r 5000-5999 -o /dev/null -w '%{size_download}' "$url")" 1000
check "range header" "$(header_value content-range "$url" -r 5000-5999)" "bytes 5000-5999/$size"

curl -s -r 5000-5999 -o "$WORK/mid.bin" "$url"
tail -c +5001 "$LIB/BLAME!/BLAME! Master Edition v01.kepub.epub" | head -c 1000 > "$WORK/mid.want"
cmp -s "$WORK/mid.bin" "$WORK/mid.want" || fail "the ranged download does not match the file at that offset"
say "range bytes" "match"

check "suffix range" "$(curl -s -r -100 -o /dev/null -w '%{size_download}' "$url")" 100
check "open range" "$(curl -s -r 1000- -o /dev/null -w '%{size_download}' "$url")" "$((size - 1000))"
check "unsatisfiable range" "$(status -r "$size-" "$url")" 416

grab epub_url "$babel" '.NewEntitlement.BookMetadata.DownloadUrls[0].Url'
check "epub download" "$(status "$epub_url")" 200
check "epub type" "$(header content-type "$epub_url")" application/epub+zip

section "initialization"
init=$(curl -s "$(api /kobo/v1/initialization)")
check "image host" "$(printf '%s' "$init" | jq -r '.Resources.image_host')" "$BASE"
template=$(printf '%s' "$init" | jq -r '.Resources.image_url_template')
[[ $template == *"$KEY"* ]] || fail "image template does not carry the key: $template"
say "image template" "$template"

section "drop"
check "drop page" "$(status "$(api /drop)")" 200
check "drop without a cookie" "$(status "$BASE/drop")" 303
check "stylesheet" "$(status "$BASE/style.css")" 200
check "multiple files" "$(curl -s "$(api /drop)" | grep -c 'name="file" accept="[^"]*" multiple')" 1

cp "$LIB/BLAME!/BLAME! Master Edition v01.kepub.epub" "$WORK/drop-test.kepub.epub"
body=$(curl -s -L -F "file=@$WORK/drop-test.kepub.epub" "$(api /drop/upload)")
[[ $body == *"Book added"* ]] || fail "drop upload did not confirm"
json "books after drop" "$(curl -s "$(api /kobo/v1/library/sync)")" 'length' 6

body=$(curl -s -L -F "file=@$WORK/drop-test.kepub.epub;filename=../evil.epub" "$(api /drop/upload)")
[[ $body == *"Only .epub, .cbz and .pdf"* ]] || fail "a path in the upload name was accepted"

printf 'not a book' > "$WORK/notes.txt"
body=$(curl -s -L -F "file=@$WORK/notes.txt" "$(api /drop/upload)")
[[ $body == *"Only .epub, .cbz and .pdf"* ]] || fail "a txt file was accepted"

rm -f "$LIB/drop-test.kepub.epub"

section "root"
check "root offers sign-in" "$(status "$BASE/")" 200
[[ $(curl -s "$BASE/") == *'name="password"'* ]] || fail "root did not ask for a password"
[[ $(curl -s "$BASE/") == *'name="file"'* ]] && fail "root showed the upload without a key"
[[ $(curl -s "$BASE/?status=bad") == *"Wrong username or password"* ]] || fail "a wrong password was not explained"
check "drop needs a cookie" "$(status "$BASE/drop")" 303
check "favicon" "$(status "$BASE/favicon.ico")" 200
check "page style" "$(status "$BASE/page.css")" 200
check "page script" "$(status "$BASE/app.js")" 200
check "nosniff" "$(header x-content-type-options "$BASE/")" nosniff
check "csp" "$(header_value content-security-policy "$BASE/" | cut -c1-21)" "default-src 'none'; s"
[[ $(curl -s "$BASE/app.js") == *"XMLHttpRequest"* ]] || fail "app.js is not the upload script"
[[ $(curl -s "$BASE/") != *'</style>'* ]] || fail "the login page still carries inline style"
check "favicon type" "$(header content-type "$BASE/favicon.ico")" image/x-icon
check "reader style" "$(status "$BASE/reader.css")" 200
check "reader script" "$(status "$BASE/reader.js")" 200

if command -v node >/dev/null; then
    node --check "$DIR/../src/read/reader.js" || fail "the reader script does not parse"
    node --check "$DIR/../src/read/sw.js" || fail "the worker does not parse"
    say "reader script parses" yes
fi

jar=$WORK/jar.txt
check "wrong key" "$(curl -s -o /dev/null -w '%{http_code}' -c "$jar" -d "username=admin" -d "password=wrong" "$BASE/login")" 303
[[ $(curl -s -b "$jar" "$BASE/") == *'name="file"'* ]] && fail "a wrong key unlocked the page"

check "right key" "$(curl -s -o /dev/null -w '%{http_code}' -c "$jar" -d "username=admin" -d "password=$KEY" "$BASE/login")" 303
[[ $(curl -s -b "$jar" "$BASE/drop") == *'name="file"'* ]] || fail "the right key did not unlock the drop page"
[[ $(curl -s -b "$jar" "$BASE/shelf") == *'class="shelf-grid"'* ]] || fail "the right key did not unlock the shelf"

check "upload without a cookie" "$(status -X POST -F "file=@$WORK/drop-test.kepub.epub" "$BASE/upload")" 303

body=$(curl -s -L -b "$jar" -F "file=@$WORK/drop-test.kepub.epub" "$BASE/upload")
[[ $body == *"Book added"* ]] || fail "a cookie upload did not confirm"
json "books after root upload" "$(curl -s "$(api /kobo/v1/library/sync)")" 'length' 6
rm -f "$LIB/drop-test.kepub.epub"

section "read"
for _ in $(seq 1 20); do
    [ "$(curl -s "$(api /kobo/v1/library/sync)" | jq 'length')" -eq 5 ] && break
    sleep 1
done

check "read redirects to the shelf" "$(status "$BASE/read")" 303
shelf=$(curl -s -b "$jar" "$BASE/shelf")
[[ $shelf == *'class="shelf-grid"'* ]] || fail "the shelf does not render"
[[ $shelf == *'/reader.css'* ]] || fail "the shelf does not ask for the reader stylesheet"
[[ $(curl -s "$BASE/reader.css") == *'#page[hidden]'* ]] || fail "the reader css leaves the empty frame on top of the page plate"
book=$(sed -n 's#.*href="/read/\([0-9a-f-]\{36\}\)".*#\1#p' <<< "$shelf" | head -1)
[ -n "$book" ] || fail "the shelf shows no book"

check "reader page" "$(status -b "$jar" "$BASE/read/$book")" 200
check "shelf gzip" "$(header_value content-encoding "$BASE/shelf" -b "$jar" -H 'Accept-Encoding: gzip')" gzip
check "shelf is never cached" "$(header_value cache-control "$BASE/shelf" -b "$jar")" no-store
check "versioned asset is immutable" \
    "$(header_value cache-control "$BASE/reader.css?v=1" | grep -c immutable)" 1
manifest=$(curl -s -b "$jar" "$BASE/read/$book/manifest")
json "manifest title" "$manifest" '.title | length > 0' true
json "manifest chapters" "$manifest" '.chapters | length > 0' true
href=$(printf '%s' "$manifest" | jq -r '.chapters[0].href')

chapter=$(curl -s -D "$HDRS" -b "$jar" "$BASE/read/$book/res/$href")
[[ $chapter == *"<html"* ]] || fail "a chapter did not come back as html"
grep -qi 'x-frame-options: SAMEORIGIN' "$HDRS" || fail "a chapter is not frameable from the reader"
grep -qi "content-security-policy:.*sandbox" "$HDRS" || fail "a chapter is not sandboxed"
check "chapter traversal" "$(status --path-as-is -b "$jar" "$BASE/read/$book/res/../META-INF/container.xml")" 404
check "manifest without a cookie" "$(status "$BASE/read/$book/manifest")" 404
check "progress without a cookie" "$(status -X PUT -H 'content-type: application/json' \
    -d '{"percent":1,"chapter":"x","chapter_percent":0,"page":0,"status":"Reading"}' \
    "$BASE/read/$book/progress")" 404

check "progress write" "$(status -X PUT -b "$jar" -H 'content-type: application/json' \
    -d "{\"percent\":33.3,\"chapter\":\"$href\",\"chapter_percent\":10,\"page\":0,\"status\":\"Reading\"}" \
    "$BASE/read/$book/progress")" 204
json "progress stored" "$(cat "$LIB/.kopen-progress/$book.json")" '.percent == 33.3' true
[ -f "$LIB/.kopen-progress/$book.json" ] || fail "progress is not kept in .kopen-progress"
json "state to the device" "$(curl -s "$(api "/kobo/v1/library/$book/state")")" \
    '.ReadingStates[0].CurrentBookmark.ProgressPercent' 33.3

check "device state" "$(status -X PUT -H 'content-type: application/json' \
    -d '{"ReadingStates":[{"CurrentBookmark":{"ProgressPercent":66.6,"ContentSourceProgressPercent":20,"Location":{"Source":"OEBPS/chapter1.xhtml","Type":"KoboSpan","Value":"kobo.2.1"}},"StatusInfo":{"Status":"Reading"}}]}' \
    "$(api "/kobo/v1/library/$book/state")")" 200
json "device state stored" "$(cat "$LIB/.kopen-progress/$book.json")" '.percent' 66.6

token=$(curl -s -D - -o /dev/null "$(api /kobo/v1/library/sync)" | tr -d '\r' | sed -n 's/^x-kobo-synctoken: //p')
status -X PUT -b "$jar" -H 'content-type: application/json' \
    -d "{\"percent\":71.5,\"chapter\":\"$href\",\"chapter_percent\":50,\"page\":0,\"status\":\"Reading\"}" \
    "$BASE/read/$book/progress" > /dev/null
events=$(curl -s -H "x-kobo-synctoken: $token" "$(api /kobo/v1/library/sync)" | jq 'length')
[ "$events" -ge 1 ] || fail "a progress change did not invalidate the sync token"
say "sync after a turn" "$events"
json "state in the sync payload" "$(curl -s "$(api /kobo/v1/library/sync)")" \
    '[.[] | select(.NewEntitlement.BookEntitlement.Id == "'"$book"'") | .NewEntitlement.ReadingState.CurrentBookmark.ProgressPercent][0]' 71.5

section "installable"
manifest=$(curl -s "$BASE/manifest.webmanifest")
json "manifest start" "$manifest" '.start_url' "/"
json "manifest display" "$manifest" '.display' "standalone"
json "manifest icons" "$manifest" '[.icons[] | select(.sizes == "512x512")] | length' 2
check "manifest type" "$(header content-type "$BASE/manifest.webmanifest")" "application/manifest+json"
check "service worker" "$(status "$BASE/sw.js")" 200
check "service worker type" "$(header content-type "$BASE/sw.js")" "text/javascript;"
body=$(curl -s "$BASE/sw.js")
[[ $body == *"kopen-book-"* ]] || fail "the worker has no per-book cache"
[[ $body == *"offline-save"* ]] || fail "the worker takes no offline save"
check "icon 192" "$(status "$BASE/icon-192.png")" 200
check "icon 512" "$(status "$BASE/icon-512.png")" 200
check "icon maskable" "$(status "$BASE/icon-maskable-512.png")" 200
check "offline page" "$(status "$BASE/offline")" 200
[[ $(curl -s -b "$jar" "$BASE/shelf") == *'rel="manifest"'* ]] || fail "the shelf does not link the manifest"
[[ $(curl -s -b "$jar" "$BASE/shelf") == *'apple-mobile-web-app-capable'* ]] || fail "the shelf carries no ios standalone meta"

section "merge"
shelf=$(curl -s -b "$jar" "$BASE/shelf")
second=$(grep -o 'href="/read/[0-9a-f-]\{36\}"' <<< "$shelf" | sed 's#href="/read/##; s#"##' | sed -n 2p)
[ -n "$second" ] || fail "the shelf shows fewer than two books"

sleep 1
status -X PUT -b "$jar" -H 'content-type: application/json' \
    -d '{"percent":40,"chapter":"a","chapter_percent":10,"page":0,"status":"Reading"}' \
    "$BASE/read/$second/progress" > /dev/null

shelf=$(curl -s -b "$jar" "$BASE/shelf")
first=$(grep -o 'href="/read/[0-9a-f-]\{36\}"' <<< "$shelf" | sed 's#href="/read/##; s#"##' | sed -n 1p)
[ "$first" = "$second" ] || fail "a book with fresh progress is not on top"
row=$(grep "data-book=\"$second\"" <<< "$shelf")
[[ $row == *'data-action="read"'* && $row == *'data-action="unread"'* ]] || fail "in-progress book is missing cover read/unread buttons"

status -X PUT -H 'content-type: application/json' \
    -d '{"ReadingStates":[{"CurrentBookmark":{"ProgressPercent":15,"ContentSourceProgressPercent":5,"Location":{"Source":"a","Type":"KoboSpan","Value":""}},"StatusInfo":{"Status":"Reading"}}]}' \
    "$(api "/kobo/v1/library/$second/state")" > /dev/null
json "a later but shorter position loses" "$(cat "$LIB/.kopen-progress/$second.json")" '.percent == 40' true

status -X PUT -H 'content-type: application/json' \
    -d '{"ReadingStates":[{"CurrentBookmark":{"ProgressPercent":55,"ContentSourceProgressPercent":5,"Location":{"Source":"a","Type":"KoboSpan","Value":""}},"StatusInfo":{"Status":"Reading"}}]}' \
    "$(api "/kobo/v1/library/$second/state")" > /dev/null
json "a further position wins" "$(cat "$LIB/.kopen-progress/$second.json")" '.percent == 55' true

status -X PUT -H 'content-type: application/json' \
    -d '{"ReadingStates":[{"CurrentBookmark":{"ProgressPercent":0,"ContentSourceProgressPercent":0,"Location":{"Source":"a","Type":"KoboSpan","Value":""}},"StatusInfo":{"Status":"ReadyToRead"}}]}' \
    "$(api "/kobo/v1/library/$second/state")" > /dev/null
json "unread resets the position" "$(cat "$LIB/.kopen-progress/$second.json")" '.percent == 0' true
json "unread resets the status" "$(cat "$LIB/.kopen-progress/$second.json")" '.status == "ReadyToRead"' true

shelf=$(curl -s -b "$jar" "$BASE/shelf")
first=$(grep -o 'href="/read/[0-9a-f-]\{36\}"' <<< "$shelf" | sed 's#href="/read/##; s#"##' | sed -n 1p)
[ "$first" != "$second" ] || fail "an unread book still sorts as recently read"
row=$(grep "data-book=\"$second\"" <<< "$shelf")
[[ $row != *'data-action='* ]] || fail "unread book still shows cover action buttons"

status -X PUT -H 'content-type: application/json' \
    -d '{"ReadingStates":[{"CurrentBookmark":{"ProgressPercent":12,"ContentSourceProgressPercent":5,"Location":{"Source":"a","Type":"KoboSpan","Value":""}},"StatusInfo":{"Status":"Finished"}}]}' \
    "$(api "/kobo/v1/library/$second/state")" > /dev/null
json "finished is 100%" "$(cat "$LIB/.kopen-progress/$second.json")" '.percent == 100' true
shelf=$(curl -s -b "$jar" "$BASE/shelf")
row=$(grep "data-book=\"$second\"" <<< "$shelf")
[[ $row == *'data-action="unread"'* && $row != *'data-action="read"'* ]] || fail "finished book should only show the unread cover button"

section "batch"
cp "$LIB/R.F. Kuang/Babel - Rebecca F. Kuang (2022).epub" "$WORK/one.epub"
cp "$LIB/R.F. Kuang/Babel - Rebecca F. Kuang (2022).epub" "$WORK/two.epub"
body=$(curl -s -L -F "file=@$WORK/one.epub" -F "file=@$WORK/two.epub" "$(api /drop/upload)")
[ "$(grep -o "Book added" <<< "$body" | wc -l)" -eq 2 ] || fail "two files in one request did not both confirm"
[ -f "$LIB/one.epub" ] && [ -f "$LIB/two.epub" ] || fail "a file from the batch is missing"
json "books after batch" "$(curl -s "$(api /kobo/v1/library/sync)")" 'length' 7
rm -f "$LIB/one.epub" "$LIB/two.epub"

section "delete"
cp "$LIB/R.F. Kuang/Babel - Rebecca F. Kuang (2022).epub" "$WORK/delete-me.epub"
body=$(curl -s -L -F "file=@$WORK/delete-me.epub" "$(api /drop/upload)")
[[ $body == *"Book added"* ]] || fail "the book to delete was not added"

sync=$(curl -s "$(api /kobo/v1/library/sync)")
json "books before delete" "$sync" 'length' 6

delete_id=$(printf '%s' "$sync" | jq -r '[.[] | select(.NewEntitlement.BookMetadata.DownloadUrls[0].Url | endswith("delete-me.epub"))][0].NewEntitlement.BookEntitlement.Id')
[ -n "$delete_id" ] && [ "$delete_id" != "null" ] || fail "cannot find the book to delete in the sync payload"

touch -d '60 days ago' "$LIB/delete-me.epub"
status -X PUT -b "$jar" -H 'content-type: application/json' \
    -d '{"percent":12,"chapter":"OEBPS/chapter1.xhtml","chapter_percent":4,"page":0,"status":"Reading"}' \
    "$BASE/read/$delete_id/progress" > /dev/null
check "delete" "$(status -X DELETE "$(api "/kobo/v1/library/$delete_id")")" 204
check "delete again" "$(status -X DELETE "$(api "/kobo/v1/library/$delete_id")")" 204
[ ! -f "$LIB/delete-me.epub" ] || fail "the file is still in the library"
[ ! -f "$LIB/.kopen-progress/$delete_id.json" ] || fail "the progress survived the delete"
[ -f "$LIB/.kopen-trash/delete-me.epub" ] || fail "the file is not at the top of the trash"
[ -z "$(find "$LIB/.kopen-trash" -mindepth 1 -type d)" ] || fail "the trash grew a dated subfolder"
age=$(( $(date +%s) - $(date -r "$LIB/.kopen-trash/delete-me.epub" +%s) ))
[ "$age" -lt 60 ] || fail "the trashed file kept the age it had in the library"
json "books after delete" "$(curl -s "$(api /kobo/v1/library/sync)")" 'length' 5
check "delete unknown" "$(status -X DELETE "$(api "/kobo/v1/library/00000000-0000-4000-8000-000000000000")")" 204

section "manga"
check "profile picker" "$(curl -s "$(api /drop)" | grep -c '<select name="profile"')" 1

body=$(curl -s -L -F "file=@$WORK/manga/cbz/Fire Punch v03.cbz" -F profile=KoL "$(api /drop/upload)")
[[ $body == *"Converted and added"* ]] || fail "convert: no confirmation on the page"
[ -f "$LIB/Fire Punch v03.kepub.epub" ] || fail "convert: no kepub in the library"

sync=$(curl -s "$(api /kobo/v1/library/sync)")
json "books after convert" "$sync" 'length' 6
json "converted format" "$(book "Fire Punch v03")" '.NewEntitlement.BookMetadata.DownloadUrls | map(.Format) | join(",")' KEPUB
json "converted series" "$(book "Fire Punch v03")" '.NewEntitlement.BookMetadata.Series.Name' "Fire Punch"
rm -f "$LIB/Fire Punch v03.kepub.epub"

body=$(curl -s -L -F "file=@$WORK/manga/cbz/Fire Punch v04.pdf" -F profile=KoL "$(api /drop/upload)")
[[ $body == *"Converted and added"* ]] || fail "pdf: no confirmation on the page"
[ -f "$LIB/Fire Punch v04.kepub.epub" ] || fail "pdf: no kepub in the library"
rm -f "$LIB/Fire Punch v04.kepub.epub"

body=$(curl -s -L -F "file=@$WORK/manga/cbz/Fire Punch v03.cbz" -F profile=KPW5 "$(api /drop/upload)")
[[ $body == *"Converted and added"* ]] || fail "kindle profile: no confirmation"
[ -f "$LIB/Fire Punch v03.epub" ] || fail "kindle profile did not write a plain .epub"

body=$(curl -s -L -F "file=@$WORK/manga/cbz/Fire Punch v03.cbz" -F profile=XX "$(api /drop/upload)")
[[ $body == *"Unknown e-reader"* ]] || fail "an unknown profile was accepted"

body=$(curl -s -L -F "file=@$WORK/manga/cbz/fail.cbz" -F profile=KoL "$(api /drop/upload)")
[[ $body == *"KCC could not convert"* ]] || fail "a failing kcc was reported as a success"

rm -f "$LIB/Fire Punch v03.epub"
say "manga" "9 checks"

section "manga off"
port=$(printf '%s' "$BASE" | sed -nE 's|^https?://[^:/]+:([0-9]+).*|\1|p')
off_port=$(( ${port:-3000} + 1 ))
KCC_BIN=/nonexistent KOBINK_PORT=$off_port PUBLIC_URL="http://127.0.0.1:$off_port" "$BIN" >"$WORK/off.log" 2>&1 &
off=$!

for _ in $(seq 1 20); do
    [ "$(status "http://127.0.0.1:$off_port/")" != "000" ] && break
    sleep 1
done

grep -q "kcc: missing" "$WORK/off.log" || fail "the image without kcc does not say so at startup"

body=$(curl -s "http://127.0.0.1:$off_port/$KEY/drop")
[[ $body == *"built with KCC"* ]] || fail "the page did not say that KCC is missing"
[[ $body == *'<select name="profile"' ]] && fail "the profile picker appeared without KCC"

body=$(curl -s -L -F "file=@$WORK/manga/cbz/Fire Punch v03.cbz" "http://127.0.0.1:$off_port/$KEY/drop/upload")
[[ $body == *"no KCC"* ]] || fail "a cbz was accepted without kcc"
kill "$off" 2>/dev/null || true
say "page without kcc" "hint only"

section "fixed layout"
cp "$WORK/manga/fixed/Fire Punch v05.kepub.epub" "$LIB/"
for _ in $(seq 1 20); do
    fixed=$(curl -s "$(api /kobo/v1/library/sync)" | jq -r '[.[] | select(.NewEntitlement.BookMetadata.Title == "Fire Punch v05")][0].NewEntitlement.BookEntitlement.Id // empty')
    [ -n "$fixed" ] && break
    sleep 1
done
[ -n "$fixed" ] || fail "the fixed-layout book did not reach the library"

manifest=$(curl -s -b "$jar" "$BASE/read/$fixed/manifest")
json "fixed layout" "$manifest" '.layout' fixed
json "fixed pages" "$manifest" '.pages | length' 3
json "fixed version" "$manifest" '.version | length > 0' true

body=$(curl -s -b "$jar" "$BASE/read/$fixed")
[[ $body == *'id="offline"'* ]] || fail "the reader has no offline control"

page=$(printf '%s' "$manifest" | jq -r '.pages[1].src')
check "page image" "$(status -b "$jar" "$BASE/read/$fixed/res/$page")" 200
check "page image type" "$(header content-type "$BASE/read/$fixed/res/$page" -b "$jar")" image/png
check "page image cache" "$(header_value cache-control "$BASE/read/$fixed/res/$page" -b "$jar")" "private, max-age=600"
check "page image immutable" "$(header_value cache-control "$BASE/read/$fixed/res/$page?v=1" -b "$jar")" "private, max-age=31536000, immutable"

check "page position" "$(status -X PUT -b "$jar" -H 'content-type: application/json' \
    -d '{"percent":66.6,"chapter":"","chapter_percent":0,"page":2,"status":"Reading"}' \
    "$BASE/read/$fixed/progress")" 204
json "page position stored" "$(cat "$LIB/.kopen-progress/$fixed.json")" '.page == 2' true

section "background"
for _ in $(seq 1 20); do
    [ "$(grep -c 'library refreshed' "$LOG" || true)" -ge 1 ] && break
    sleep 1
done
refreshes=$(grep -c 'library refreshed' "$LOG" || true)
[ "$refreshes" -ge 1 ] || fail "no background refresh was logged"
say "refresh logged" "$refreshes"
check "key logged" "$(grep -c "api key: *$KEY" "$LOG" || true)" 1

printf '\n%d checks passed\n' "$checks"
