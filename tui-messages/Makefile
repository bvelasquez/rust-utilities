SHELL := /bin/bash
PREFIX ?= $(HOME)/.local/bin
TMD_BIN := target/release/tmd
TM_BIN := target/release/tm

.PHONY: build release test check fmt install uninstall clean dist e2e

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

uninstall:
	rm -f $(PREFIX)/tmd $(PREFIX)/tm

clean:
	cargo clean

dist:
	./scripts/dist.sh

e2e:
	cargo test -p tm-server --test e2e_sync --test e2e_binaries
