PREFIX ?= $(HOME)/.local
bindir = $(PREFIX)/bin
datadir = $(PREFIX)/share
target = $(or $(CARGO_TARGET_DIR),target)

files = \
	$(bindir)/rimkey \
	$(datadir)/systemd/user/rimkey.service \
	$(datadir)/applications/rimkey.desktop \
	$(datadir)/icons/hicolor/scalable/apps/rimkey.svg

.PHONY: install uninstall

install:
	cargo build --release --locked
	install -Dm755 $(target)/release/rimkey $(DESTDIR)$(bindir)/rimkey
	install -Dm644 packaging/rimkey.svg $(DESTDIR)$(datadir)/icons/hicolor/scalable/apps/rimkey.svg
	install -d $(DESTDIR)$(datadir)/systemd/user $(DESTDIR)$(datadir)/applications
	sed 's|^ExecStart=rimkey|ExecStart=$(bindir)/rimkey|' packaging/rimkey.service > $(DESTDIR)$(datadir)/systemd/user/rimkey.service
	sed 's|^Exec=rimkey|Exec=$(bindir)/rimkey|' packaging/rimkey.desktop > $(DESTDIR)$(datadir)/applications/rimkey.desktop
	@echo 'To start Rimkey now and at every login: systemctl --user enable --now rimkey.service'

uninstall:
ifeq ($(DESTDIR),)
	-systemctl --user disable --now rimkey.service
endif
	rm -f $(addprefix $(DESTDIR),$(files))
