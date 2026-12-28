#!/bin/bash
# Publish a rule pack to the same orphan branch that serves app updates.
#
#   scripts/publish-rules.sh [--source FILE] [--metadata FILE] [--key FILE]
#                            [--dry-run] [--no-push] [--branch NAME]
#
# The pack and its manifest are written to artifacts/ and committed as a fresh
# root tree based on origin/releases, so installers already on that branch are
# preserved. Only squid-intel.json, squid-intel.sig and the manifest's pack file
# are replaced.
set -euo pipefail
cd "$(dirname "$0")/.."

BRANCH="${SQUID_RELEASE_BRANCH:-releases}"
SOURCE="packaging/intel/delivery-probe.yar"
METADATA="packaging/intel/delivery-probe.json"
KEY_FILE="${SQUID_INTEL_KEY:-}"
DRY_RUN=0
NO_PUSH=0

while [ $# -gt 0 ]; do
  case "$1" in
    --source) SOURCE="$2"; shift 2 ;;
    --metadata) METADATA="$2"; shift 2 ;;
    --key) KEY_FILE="$2"; shift 2 ;;
    --dry-run) DRY_RUN=1; shift ;;
    --no-push) NO_PUSH=1; shift ;;
    --branch) BRANCH="$2"; shift 2 ;;
    -h|--help)
      sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

test -f "$SOURCE" || { echo "rule source not found: $SOURCE" >&2; exit 1; }
test -f "$METADATA" || { echo "rule metadata not found: $METADATA" >&2; exit 1; }

STAGE=$(mktemp -d /tmp/squid-intel-publish.XXXXXX)
INDEX_FILE=$(mktemp /tmp/squid-intel-index.XXXXXX)
MANIFEST="$STAGE/squid-intel.json"
SIGNATURE="$STAGE/squid-intel.sig"
trap 'rm -rf "$STAGE" "$INDEX_FILE"' EXIT

PACK_NAME=$(python3 - "$SOURCE" "$METADATA" "$STAGE" <<'PY'
import datetime
import hashlib
import json
import pathlib
import re
import sys

source_path, metadata_path, stage = map(pathlib.Path, sys.argv[1:4])
source = source_path.read_bytes().decode("utf-8")
metadata = json.loads(metadata_path.read_text(encoding="utf-8"))

def fail(message):
    raise SystemExit(f"invalid rule metadata: {message}")

if metadata.get("schema") != 1:
    fail("schema must be 1")
revision = metadata.get("revision")
if isinstance(revision, bool) or not isinstance(revision, int) or revision < 1:
    fail("revision must be a positive integer")
date = metadata.get("date")
if not isinstance(date, str) or not re.fullmatch(r"\d{4}-\d{2}-\d{2}", date):
    fail("date must be YYYY-MM-DD")
try:
    datetime.date.fromisoformat(date)
except ValueError as error:
    fail(f"date is not a calendar date ({error})")

pack = metadata.get("pack")
reserved = {
    "CON", "PRN", "AUX", "NUL",
    *(f"COM{index}" for index in range(1, 10)),
    *(f"LPT{index}" for index in range(1, 10)),
}
if (
    not isinstance(pack, str)
    or len(pack) > 200
    or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*\.json", pack)
    or pack.lower() in {"squid-intel.json", "squid-update.json"}
    or ".." in pack
    or pack.split(".", 1)[0].upper() in reserved
):
    fail("pack must be a safe .json basename that does not collide with release metadata")

rules = metadata.get("rules")
if not isinstance(rules, list) or not rules:
    fail("rules must be a non-empty list")
normalised = []
seen = set()
for rule in rules:
    if not isinstance(rule, dict):
        fail("each rule must be an object")
    name = rule.get("name")
    if not isinstance(name, str) or not re.fullmatch(r"[A-Za-z0-9_]+", name):
        fail(f"rule name {name!r} is not a YARA identifier")
    if name in seen:
        fail(f"duplicate rule name {name!r}")
    seen.add(name)
    level = rule.get("level")
    if level not in {"signature", "behaviour"}:
        fail(f"rule {name!r} has unsupported level {level!r}")
    for field in ("description", "family"):
        if not isinstance(rule.get(field), str):
            fail(f"rule {name!r} needs a string {field}")
    normalised.append(
        {
            "name": name,
            "description": rule["description"],
            "family": rule["family"],
            "level": level,
        }
    )

source_rules = set(
    re.findall(
        r"^\s*(?:private\s+)?rule\s+([A-Za-z_][A-Za-z0-9_]*)\b",
        source,
        flags=re.MULTILINE,
    )
)
missing = sorted(seen - source_rules)
if missing:
    fail("metadata names rules missing from the source: " + ", ".join(missing))

# `serde_json::to_vec_pretty` writes these two struct fields in order with two
# spaces, UTF-8 preserved, and no trailing newline. intel::read_record hashes
# this exact reconstruction after a restart, so a different layout would make a
# freshly installed pack look corrupt on the next launch.
pack_bytes = json.dumps(
    {"revision": revision, "source": source},
    indent=2,
    ensure_ascii=False,
).encode("utf-8")
if len(pack_bytes) > 8 * 1024 * 1024:
    fail("pack exceeds the 8 MiB client limit")

manifest = {
    "schema": 1,
    "revision": revision,
    "date": date,
    "pack": pack,
    "sha256": hashlib.sha256(pack_bytes).hexdigest(),
    "size": len(pack_bytes),
    "rules": normalised,
}
manifest_bytes = (
    json.dumps(manifest, indent=2, ensure_ascii=False) + "\n"
).encode("utf-8")

(stage / pack).write_bytes(pack_bytes)
(stage / "squid-intel.json").write_bytes(manifest_bytes)
print(pack)
PY
)

REVISION=$(python3 - "$MANIFEST" <<'PY'
import json, sys
print(json.load(open(sys.argv[1], encoding="utf-8"))["revision"])
PY
)

echo "== rule pack r$REVISION =="
python3 - "$MANIFEST" "$STAGE/$PACK_NAME" <<'PY'
import json, pathlib, sys
manifest = json.load(open(sys.argv[1], encoding="utf-8"))
print(
    f"  {manifest['pack']:<42} {manifest['size']:>10} B  "
    f"{manifest['sha256'][:16]}…"
)
for rule in manifest["rules"]:
    print(f"  rule {rule['name']} ({rule['level']})")
PY

if [ -n "$KEY_FILE" ]; then
  python3 scripts/release-key.py sign "$KEY_FILE" "$MANIFEST" > "$SIGNATURE"
  PUBLIC_FILE="${KEY_FILE%.ed25519}.pub"
  if [ "$PUBLIC_FILE" != "$KEY_FILE" ] && [ -f "$PUBLIC_FILE" ]; then
    python3 scripts/release-key.py verify "$PUBLIC_FILE" "$MANIFEST" "$SIGNATURE"
  fi
  echo "== manifest signed with $KEY_FILE =="
else
  echo "== manifest unsigned =="
fi

mkdir -p artifacts
if [ -f artifacts/squid-intel.json ]; then
  OLD_ARTIFACT_PACK=$(python3 - artifacts/squid-intel.json <<'PY' || true
import json, pathlib, re, sys
try:
    pack = json.loads(pathlib.Path(sys.argv[1]).read_text(encoding="utf-8")).get("pack", "")
    if isinstance(pack, str) and re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*\.json", pack):
        print(pack)
except Exception:
    pass
PY
)
  if [ -n "$OLD_ARTIFACT_PACK" ] && [ "$OLD_ARTIFACT_PACK" != "$PACK_NAME" ]; then
    rm -f "artifacts/$OLD_ARTIFACT_PACK"
  fi
fi
cp "$STAGE/$PACK_NAME" "artifacts/$PACK_NAME"
cp "$MANIFEST" artifacts/squid-intel.json
if [ -s "$SIGNATURE" ]; then
  cp "$SIGNATURE" artifacts/squid-intel.sig
else
  rm -f artifacts/squid-intel.sig
fi

REMOTE_REF="refs/remotes/origin/$BRANCH"
LOCAL_REF="refs/heads/$BRANCH"
if git rev-parse --verify --quiet "$REMOTE_REF^{commit}" >/dev/null; then
  BASE_REF="$REMOTE_REF"
elif git rev-parse --verify --quiet "$LOCAL_REF^{commit}" >/dev/null; then
  BASE_REF="$LOCAL_REF"
else
  echo "no existing $BRANCH tree; fetch origin $BRANCH first" >&2
  exit 1
fi
BASE_COMMIT=$(git rev-parse "$BASE_REF^{commit}")
echo "== base tree: $BASE_REF ($(git rev-parse --short "$BASE_COMMIT")) =="

OLD_PACK=""
if git cat-file -e "$BASE_COMMIT:squid-intel.json" 2>/dev/null; then
  OLD_PACK=$(git show "$BASE_COMMIT:squid-intel.json" | python3 -c '
import json, re, sys
try:
    pack = json.load(sys.stdin).get("pack", "")
    if isinstance(pack, str) and re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*\.json", pack):
        print(pack)
except Exception:
    pass
' || true)
fi

export GIT_INDEX_FILE="$INDEX_FILE"
git read-tree "$BASE_COMMIT"
REMOVE_PATHS=(squid-intel.json squid-intel.sig "$PACK_NAME")
[ -n "$OLD_PACK" ] && REMOVE_PATHS+=("$OLD_PACK")
for path in "${REMOVE_PATHS[@]}"; do
  if git ls-files --error-unmatch -- "$path" >/dev/null 2>&1; then
    git update-index --force-remove -- "$path"
  fi
done
git update-index --add --cacheinfo "100644,$(git hash-object -w "$STAGE/$PACK_NAME"),$PACK_NAME"
git update-index --add --cacheinfo "100644,$(git hash-object -w "$MANIFEST"),squid-intel.json"
if [ -s "$SIGNATURE" ]; then
  git update-index --add --cacheinfo "100644,$(git hash-object -w "$SIGNATURE"),squid-intel.sig"
fi
TREE=$(git write-tree)
COMMIT=$(git commit-tree "$TREE" -m "intel r$REVISION")
unset GIT_INDEX_FILE

if [ "$DRY_RUN" = 1 ]; then
  echo "== dry run: $COMMIT would become $BRANCH =="
  git ls-tree -rl "$COMMIT" | while read -r mode type hash size name; do
    printf '  %12s B  %s\n' "$size" "$name"
  done
  exit 0
fi

git update-ref "$LOCAL_REF" "$COMMIT"
echo "committed intel r$REVISION as $(git rev-parse --short "$BRANCH")"

if [ "$NO_PUSH" = 1 ]; then
  echo "--no-push: committed locally on $BRANCH"
  exit 0
fi

echo "== pushing $BRANCH =="
git push --force-with-lease="refs/heads/$BRANCH:$BASE_COMMIT" origin "$BRANCH"
echo "published intel r$REVISION"
