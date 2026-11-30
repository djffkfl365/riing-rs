# Build and install riing. `make install` only copies files; see
# docs/design/0006-packaging.md for the commands to run afterwards.

PREFIX      ?= /usr/local
BINDIR      ?= $(PREFIX)/bin
LIBDIR      ?= $(PREFIX)/lib
UDEVDIR     ?= $(LIBDIR)/udev
UNITDIR     ?= $(LIBDIR)/systemd/system
SYSUSERSDIR ?= $(LIBDIR)/sysusers.d
DOCDIR      ?= $(PREFIX)/share/doc/riing
DESTDIR     ?=
CARGO       ?= cargo

RELEASE := target/release

.PHONY: all build install uninstall check clean

all: build

build:
	$(CARGO) build --release --locked

check:
	$(CARGO) fmt --check
	$(CARGO) clippy --all-targets --locked -- -D warnings
	$(CARGO) test --locked

install:
	@test -x $(RELEASE)/riingd || { echo "run 'make' first (not as root)"; exit 1; }
	install -Dm755 $(RELEASE)/riingctl $(DESTDIR)$(BINDIR)/riingctl
	install -Dm755 $(RELEASE)/riingd   $(DESTDIR)$(BINDIR)/riingd
	install -Dm644 contrib/60-riing.rules $(DESTDIR)$(UDEVDIR)/rules.d/60-riing.rules
	install -Dm644 contrib/riing.sysusers $(DESTDIR)$(SYSUSERSDIR)/riing.conf
	install -d $(DESTDIR)$(UNITDIR)
	sed 's|@BINDIR@|$(BINDIR)|g' contrib/riingd.service.in > $(DESTDIR)$(UNITDIR)/riingd.service
	chmod 644 $(DESTDIR)$(UNITDIR)/riingd.service
	install -Dm644 docs/riingd.example.toml $(DESTDIR)$(DOCDIR)/riingd.example.toml
	install -Dm644 README.md $(DESTDIR)$(DOCDIR)/README.md
	@echo
	@echo "Installed. On this machine, next run:"
	@echo "  sudo systemd-sysusers"
	@echo "  sudo udevadm control --reload && sudo udevadm trigger --subsystem-match=hidraw"
	@echo "  sudo install -Dm644 $(DOCDIR)/riingd.example.toml /etc/riing/riingd.toml  # first install only"
	@echo "  sudoedit /etc/riing/riingd.toml && riingd --check"
	@echo "  sudo systemctl daemon-reload && sudo systemctl enable --now riingd"

# Stop the service first: sudo systemctl disable --now riingd
uninstall:
	rm -f $(DESTDIR)$(BINDIR)/riingctl $(DESTDIR)$(BINDIR)/riingd
	rm -f $(DESTDIR)$(UDEVDIR)/rules.d/60-riing.rules
	rm -f $(DESTDIR)$(SYSUSERSDIR)/riing.conf
	rm -f $(DESTDIR)$(UNITDIR)/riingd.service
	rm -rf $(DESTDIR)$(DOCDIR)

clean:
	$(CARGO) clean
