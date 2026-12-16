SHELL := /bin/bash
PREFIX ?= $(HOME)/.local/bin
TMD_BIN := target/release/tmd
TM_BIN := target/release/tm
TM_GUI_BIN := target/release/tm-gui

.PHONY: build release test check fmt install install-mac install-client install-desktop-icon uninstall clean dist update-beast update-mac launch e2e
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
	# Replace a setup shim symlink; BSD `install` follows it and would write
	# into /Applications/tmd.app without updating PATH's inode story clearly.
	rm -f $(PREFIX)/tmd
	install -m 0755 $(TMD_BIN) $(PREFIX)/tmd
	install -m 0755 $(TM_BIN) $(PREFIX)/tm
	install -m 0755 $(TM_GUI_BIN) $(PREFIX)/tm-gui
	@echo "installed $(PREFIX)/tmd, $(PREFIX)/tm, and $(PREFIX)/tm-gui ($$(git rev-parse --short HEAD 2>/dev/null || echo no-git))"
	@echo ""
	@echo "NOTE (macOS): LaunchAgent runs /Applications/tmd.app, NOT $(PREFIX)/tmd."
	@echo "  Prefer:  make install-mac   # install + tmd setup + restart agent"

# Full Mac server update: release binaries, refresh tmd.app / LaunchAgent, restart.
install-mac: install
	@if [ "$$(uname -s)" != "Darwin" ]; then \
		echo "install-mac is for macOS only (uname=$$(uname -s))"; \
		exit 1; \
	fi
	@echo "install-mac from git $$(git rev-parse --short HEAD) — pull first if this looks stale"
	$(PREFIX)/tmd setup --yes
	@$(MAKE) launch
	@echo ""
	@echo "Mac tmd updated and LaunchAgent restarted ($(LAUNCH_AGENT_LABEL))"
	@echo "  Expect /v1/info version like 0.1.0+$$(git rev-parse --short=12 HEAD)"
	@echo ""
	@echo "IMPORTANT: ad-hoc codesign clears Full Disk Access on every real binary change."
	@echo "  System Settings → Privacy & Security → Full Disk Access"
	@echo "  → /Applications/tmd.app  (toggle OFF, then ON — not ~/.local/bin/tmd)"
	@echo "  → make launch"
	@echo "  Check: tmd doctor   (ingest + contacts should be ok)"

# Restart the Mac LaunchAgent (`make launch`).
launch:
	@if [ "$$(uname -s)" != "Darwin" ]; then \
		echo "launch is for macOS only (uname=$$(uname -s))"; \
		exit 1; \
	fi
	launchctl kickstart -k "gui/$$(id -u)/$(LAUNCH_AGENT_LABEL)"
	@echo "restarted $(LAUNCH_AGENT_LABEL)"

# Client-only install (Linux / remote boxes that only need `tm` / `tm-gui`).
# Wayland/GNOME docks ignore window bitmaps — they match app_id → .desktop → Icon=.
install-client:
	cargo build --release -p tm-tui -p tm-gui
	install -d $(PREFIX)
	install -m 0755 $(TM_BIN) $(PREFIX)/tm
	install -m 0755 $(TM_GUI_BIN) $(PREFIX)/tm-gui
	@$(MAKE) install-desktop-icon PREFIX=$(PREFIX)

# Desktop entry + hicolor icons (safe to re-run without rebuilding).
install-desktop-icon:
	install -d $(HOME)/.local/share/applications
	install -d $(HOME)/.local/share/icons/hicolor
	@# User hicolor needs an index.theme or GTK/GNOME often won't resolve Icon=tm-gui.
	@if [ ! -f $(HOME)/.local/share/icons/hicolor/index.theme ]; then \
		install -m 0644 assets/icon/hicolor-index.theme $(HOME)/.local/share/icons/hicolor/index.theme; \
	fi
	@for s in 16 32 48 64 128 256 512; do \
		install -d $(HOME)/.local/share/icons/hicolor/$${s}x$${s}/apps; \
		install -m 0644 assets/icon/tm-icon-$${s}.png \
			$(HOME)/.local/share/icons/hicolor/$${s}x$${s}/apps/tm-gui.png; \
	done
	@# Absolute Exec/Icon so the dock finds the binary and glyph without a flaky theme cache.
	@sed -e 's|^Exec=.*|Exec=$(PREFIX)/tm-gui|' \
		-e 's|^TryExec=.*|TryExec=$(PREFIX)/tm-gui|' \
		-e 's|^Icon=.*|Icon=$(HOME)/.local/share/icons/hicolor/256x256/apps/tm-gui.png|' \
		assets/icon/tm-gui.desktop \
		> $(HOME)/.local/share/applications/tm-gui.desktop
	chmod 0644 $(HOME)/.local/share/applications/tm-gui.desktop
	-gtk-update-icon-cache -f -t $(HOME)/.local/share/icons/hicolor 2>/dev/null || true
	-update-desktop-database $(HOME)/.local/share/applications 2>/dev/null || true
	@echo "installed desktop icon → $(HOME)/.local/share/applications/tm-gui.desktop"
	@echo "  (Wayland: quit tm-gui fully, then relaunch so the dock rebinds app_id)"

uninstall:
	rm -f $(PREFIX)/tmd $(PREFIX)/tm $(PREFIX)/tm-gui
	rm -f $(HOME)/.local/share/applications/tm-gui.desktop
	rm -f $(HOME)/.local/share/icons/hicolor/*/apps/tm-gui.png

clean:
	cargo clean

dist:
	./scripts/dist.sh

# Sync + native release build of `tm` on beast-pc-linux (see scripts/update-beast-client.sh).
update-beast:
	./scripts/update-beast-client.sh

# From beast: git pull on the Mac + make install-mac (see scripts/update-mac-server.sh).
update-mac:
	./scripts/update-mac-server.sh

e2e:
	cargo test -p tm-server --test e2e_sync --test e2e_binaries
