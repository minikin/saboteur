#!/bin/sh
set -eu

usage() {
    echo "usage: $0 <version> <sha256sums_file> [github_repo]" >&2
}

if [ "$#" -lt 2 ] || [ "$#" -gt 3 ]; then
    usage
    exit 2
fi

version="${1#v}"
sums_file="$2"
github_repo="${3:-minikin/saboteur}"

if [ -z "$version" ]; then
    echo "error: version must not be empty" >&2
    exit 2
fi

case "$version" in
    *[!0-9A-Za-z._+-]*)
        echo "error: version contains invalid characters: $version" >&2
        exit 2
        ;;
esac

case "$github_repo" in
    "" | */*/* | [!A-Za-z0-9._-]* | */ | /*)
        echo "error: invalid github_repo (expected owner/repo): $github_repo" >&2
        exit 2
        ;;
    */*)
        case "$github_repo" in
            *[!A-Za-z0-9._/-]*)
                echo "error: github_repo contains invalid characters: $github_repo" >&2
                exit 2
                ;;
        esac
        ;;
    *)
        echo "error: invalid github_repo (expected owner/repo): $github_repo" >&2
        exit 2
        ;;
esac

if [ ! -f "$sums_file" ] || [ ! -r "$sums_file" ]; then
    echo "error: checksum file not found or unreadable: $sums_file" >&2
    exit 2
fi

lookup_sha256() {
    archive="$1"
    status=0
    hash=$(awk -v target="$archive" '
        {
            sub(/\r$/, "")
            if ($0 ~ /^[[:space:]]*$/) next
            if (NF < 2) next
            h = $1
            f = $0
            sub(/^[[:space:]]*[^[:space:]]+[[:space:]]+/, "", f)
            sub(/^\*/, "", f)
            sub(/^\.\//, "", f)
            if (f == target) {
                if (length(h) != 64 || h !~ /^[0-9a-fA-F]+$/) {
                    err = 2
                    exit 2
                }
                h = tolower(h)
                if (found != "" && found != h) {
                    err = 3
                    exit 3
                }
                found = h
            }
        }
        END {
            if (err != 0) {
                exit err
            }
            if (found == "") {
                exit 1
            }
            print found
        }
    ' "$sums_file") || status=$?

    case "$status" in
        0)
            printf '%s\n' "$hash"
            ;;
        1)
            echo "error: missing SHA256 checksum for $archive in $sums_file" >&2
            exit 1
            ;;
        2)
            echo "error: invalid SHA256 checksum for $archive in $sums_file (expected 64 hex chars)" >&2
            exit 1
            ;;
        3)
            echo "error: conflicting SHA256 checksums for $archive in $sums_file" >&2
            exit 1
            ;;
        *)
            echo "error: failed reading checksum for $archive from $sums_file" >&2
            exit 1
            ;;
    esac
}

sha_arm_mac=$(lookup_sha256 "saboteur-aarch64-apple-darwin.tar.gz")
sha_x64_mac=$(lookup_sha256 "saboteur-x86_64-apple-darwin.tar.gz")
sha_arm_linux=$(lookup_sha256 "saboteur-aarch64-unknown-linux-musl.tar.gz")
sha_x64_linux=$(lookup_sha256 "saboteur-x86_64-unknown-linux-musl.tar.gz")

base_url="https://github.com/${github_repo}/releases/download/v${version}"

cat <<EOF
class Saboteur < Formula
  desc "Mutation testing for any language using LLMs on your diff"
  homepage "https://github.com/${github_repo}"
  version "${version}"
  license "MIT"

  on_macos do
    on_arm do
      url "${base_url}/saboteur-aarch64-apple-darwin.tar.gz"
      sha256 "${sha_arm_mac}"
    end

    on_intel do
      url "${base_url}/saboteur-x86_64-apple-darwin.tar.gz"
      sha256 "${sha_x64_mac}"
    end
  end

  on_linux do
    on_arm do
      url "${base_url}/saboteur-aarch64-unknown-linux-musl.tar.gz"
      sha256 "${sha_arm_linux}"
    end

    on_intel do
      url "${base_url}/saboteur-x86_64-unknown-linux-musl.tar.gz"
      sha256 "${sha_x64_linux}"
    end
  end

  def install
    bin.install "saboteur"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/saboteur --version")
  end
end
EOF
