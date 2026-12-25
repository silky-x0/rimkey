PREFIX ?= $(HOME)/.local
bindir = $(PREFIX)/bin
datadir = $(PREFIX)/share
licensedir = $(datadir)/licenses/rimkey

files = \
	$(bindir)/rimkey \
	$(datadir)/systemd/user/rimkey.service \
	$(datadir)/applications/rimkey.desktop \
	$(datadir)/icons/hicolor/scalable/apps/rimkey.svg \
	$(licensedir)/LICENSE-MIT \
	$(licensedir)/LICENSE-APACHE \
	$(licensedir)/THIRD-PARTY-NOTICES.txt

# A release archive has the built program and no source.
target = $(if $(wildcard Cargo.toml),$(or $(CARGO_TARGET_DIR),target),target)
program = $(target)/release/rimkey

refuse_spaces = $(if $(word 2,x$(PREFIX)x$(DESTDIR)x),$(error PREFIX and DESTDIR may not contain spaces))

.PHONY: build install uninstall

build:
	cargo build --release --locked

install:
	$(refuse_spaces)
	@test -f $(program) || { echo '$(program) does not exist. Run make first, as yourself and not as root.' >&2; exit 1; }
	install -Dm755 $(program) $(DESTDIR)$(bindir)/rimkey
	install -Dm644 packaging/rimkey.svg $(DESTDIR)$(datadir)/icons/hicolor/scalable/apps/rimkey.svg
	install -Dm644 -t $(DESTDIR)$(licensedir) LICENSE-MIT LICENSE-APACHE THIRD-PARTY-NOTICES.txt
	install -d $(DESTDIR)$(datadir)/systemd/user $(DESTDIR)$(datadir)/applications
	sed 's|^ExecStart=rimkey|ExecStart=$(bindir)/rimkey|' packaging/rimkey.service > $(DESTDIR)$(datadir)/systemd/user/rimkey.service
	sed 's|^Exec=rimkey|Exec=$(bindir)/rimkey|' packaging/rimkey.desktop > $(DESTDIR)$(datadir)/applications/rimkey.desktop
	chmod 644 $(DESTDIR)$(datadir)/systemd/user/rimkey.service $(DESTDIR)$(datadir)/applications/rimkey.desktop
	@echo 'To start Rimkey at every login, see "Start at login" in the README.'

uninstall:
	$(refuse_spaces)
ifeq ($(DESTDIR),)
	-systemctl --user disable --now rimkey.service
	rm -f "$${XDG_CONFIG_HOME:-$$HOME/.config}/systemd/user/graphical-session.target.wants/rimkey.service"
endif
	rm -f $(addprefix $(DESTDIR),$(files))
	-rmdir $(DESTDIR)$(licensedir)
