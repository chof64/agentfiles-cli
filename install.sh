#!/bin/sh
# Install or uninstall dotfiles-cli.
#
#   curl -fsSL https://raw.githubusercontent.com/chof64/dotfiles-cli/main/install.sh | sh
#   curl -fsSL https://raw.githubusercontent.com/chof64/dotfiles-cli/main/install.sh | sh -s -- --uninstall
set -eu

REPO=chof64/dotfiles-cli
BIN=dotfiles
INSTALL_DIR="$HOME/.local/bin"

usage() {
    cat <<EOF
usage: install.sh [--uninstall]

with no arguments, installs the latest $BIN release into $INSTALL_DIR
  --uninstall   remove the binary and local state
  -h, --help    show this help
EOF
}

unsupported() {
    printf 'error: no prebuilt binary for %s %s\n' "$(uname -s)" "$(uname -m)" >&2
    printf 'supported: macOS (arm64, x86_64) and Linux (x86_64)\n' >&2
    printf 'build from source: cargo install --git https://github.com/%s\n' "$REPO" >&2
    exit 1
}

do_uninstall() {
    for path in \
        "$INSTALL_DIR/$BIN" \
        "$HOME/.config/dotfiles" \
        "$HOME/.local/share/dotfiles" \
        "$HOME/.local/state/dotfiles"; do
        if [ -e "$path" ] || [ -L "$path" ]; then
            rm -rf "$path"
            printf 'removed %s\n' "$path"
        fi
    done
    printf '%s uninstalled\n' "$BIN"
}

do_install() {
    for cmd in curl tar; do
        command -v "$cmd" >/dev/null 2>&1 ||
            { printf 'error: %s is required\n' "$cmd" >&2; exit 1; }
    done

    case "$(uname -s)" in
        Darwin)
            case "$(uname -m)" in
                arm64 | aarch64) target=aarch64-apple-darwin ;;
                x86_64 | amd64) target=x86_64-apple-darwin ;;
                *) unsupported ;;
            esac
            ;;
        Linux)
            case "$(uname -m)" in
                x86_64 | amd64) target=x86_64-unknown-linux-gnu ;;
                *) unsupported ;;
            esac
            ;;
        *) unsupported ;;
    esac

    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT HUP INT TERM

    url="https://github.com/$REPO/releases/latest/download/$BIN-$target.tar.gz"
    printf 'downloading %s\n' "$url"
    curl -fsSL "$url" -o "$tmp/$BIN.tar.gz"
    tar -xzf "$tmp/$BIN.tar.gz" -C "$tmp"

    version=$("$tmp/$BIN" --version)
    mkdir -p "$INSTALL_DIR"
    install -m 0755 "$tmp/$BIN" "$INSTALL_DIR/$BIN"
    printf 'installed %s to %s\n' "$version" "$INSTALL_DIR/$BIN"

    case ":$PATH:" in
        *":$INSTALL_DIR:"*) ;;
        *)
            printf '\n%s is not on PATH. Add this to your shell profile:\n' "$INSTALL_DIR"
            printf '  export PATH="%s:$PATH"\n' "$INSTALL_DIR"
            ;;
    esac
}

if [ "$#" -gt 1 ]; then
    usage >&2
    exit 2
fi

case "${1:-}" in
    '') do_install ;;
    --uninstall) do_uninstall ;;
    -h | --help) usage ;;
    *)
        printf 'error: unknown option: %s\n\n' "$1" >&2
        usage >&2
        exit 2
        ;;
esac
