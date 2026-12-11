SHELL := /bin/bash
PREFIX ?= $(HOME)/.local/bin
TMD_BIN := target/release/tmd
TM_BIN := target/release/tm
TM_GUI_BIN := target/release/tm-gui

.PHONY: build release test check fmt install install-mac install-client uninstall clean dist update-beast e2e
LAUNCH_AGENT_LABEL := com.tui-messages.tmd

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
	install -m 0755 $(TM_GUI_BIN) $(PREFIX)/tm-gui
	@echo "installed $(PREFIX)/tmd, $(PREFIX)/tm, and $(PREFIX)/tm-gui"
	@echo ""
	@echo "NOTE (macOS): LaunchAgent runs /Applications/tmd.app, NOT $(PREFIX)/tmd."
	@echo "  Prefer:  make install-mac   # install + tmd setup + restart agent"

# Full Mac server update: release binaries, refresh tmd.app / LaunchAgent, restart.
install-mac: install
	@if [ "$$(uname -s)" != "Darwin" ]; then \
		echo "install-mac is for macOS only (uname=$$(uname -s))"; \
		exit 1; \
	fi
	$(PREFIX)/tmd setup --yes
	launchctl kickstart -k "gui/$$(id -u)/$(LAUNCH_AGENT_LABEL)"
	@echo ""
	@echo "Mac tmd updated and LaunchAgent restarted ($(LAUNCH_AGENT_LABEL))"
	@echo ""
	@echo "IMPORTANT: replacing tmd.app often clears Full Disk Access."
	@echo "  If chat names become phone numbers or images stop loading:"
	@echo "  System Settings → Privacy & Security → Full Disk Access"
	@echo "  → remove /Applications/tmd.app if listed, add it again (on), then:"
	@echo "    launchctl kickstart -k gui/\$$(id -u)/$(LAUNCH_AGENT_LABEL)"
	@echo "  Check: tmd doctor   (ingest + contacts should be ok)"

# Client-only install (Linux / remote boxes that only need `tm` / `tm-gui`).
install-client:
	cargo build --release -p tm-tui -p tm-gui
	install -d $(PREFIX)
	install -m 0755 $(TM_BIN) $(PREFIX)/tm
	install -m 0755 $(TM_GUI_BIN) $(PREFIX)/tm-gui
	@echo "installed $(PREFIX)/tm and $(PREFIX)/tm-gui"

uninstall:
	rm -f $(PREFIX)/tmd $(PREFIX)/tm $(PREFIX)/tm-gui

clean:
	cargo clean

dist:
	./scripts/dist.sh

# Sync + native release build of `tm` on beast-pc-linux (see scripts/update-beast-client.sh).
update-beast:
	./scripts/update-beast-client.sh

e2e:
	cargo test -p tm-server --test e2e_sync --test e2e_binaries
