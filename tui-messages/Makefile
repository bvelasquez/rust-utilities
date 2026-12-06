SHELL := /bin/bash
PREFIX ?= $(HOME)/.local/bin
TMD_BIN := target/release/tmd
TM_BIN := target/release/tm

.PHONY: build release test check fmt install install-client uninstall clean dist update-beast e2e

build:
	cargo build

release:
	cargo build --release

test:
	cargo test --workspace

check:
	cargo fmt --all -- --check
	cargo clippy --workspace --all-targets -- -D warnings
	cargo test --workspace

fmt:
	cargo fmt --all

install: release
	install -d $(PREFIX)
	install -m 0755 $(TMD_BIN) $(PREFIX)/tmd
	install -m 0755 $(TM_BIN) $(PREFIX)/tm
	@echo "installed $(PREFIX)/tmd and $(PREFIX)/tm"
	@echo "on macOS run: tmd setup   # installs /Applications/tmd.app + LaunchAgent"

# Client-only install (Linux / remote boxes that only need `tm`).
install-client:
	cargo build --release -p tm-tui
	install -d $(PREFIX)
	install -m 0755 $(TM_BIN) $(PREFIX)/tm
	@echo "installed $(PREFIX)/tm"

uninstall:
	rm -f $(PREFIX)/tmd $(PREFIX)/tm

clean:
	cargo clean

dist:
	./scripts/dist.sh

# Sync + native release build of `tm` on beast-pc-linux (see scripts/update-beast-client.sh).
update-beast:
	./scripts/update-beast-client.sh

e2e:
	cargo test -p tm-server --test e2e_sync --test e2e_binaries
