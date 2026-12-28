PREFIX ?= /usr/local
BINDIR ?= $(PREFIX)/bin
SUDO ?= sudo
CARGO ?= cargo
CARGO_FLAGS ?= --locked
BINARY := target/release/xcp

.PHONY: all build debug test install uninstall clean

all: build

build:
	$(CARGO) build --release $(CARGO_FLAGS)

debug:
	$(CARGO) build $(CARGO_FLAGS)

test:
	./tests/scripts/test-linux.sh

install: build
	$(SUDO) install -Dm755 "$(BINARY)" "$(BINDIR)/xcp"

uninstall:
	$(SUDO) rm -f "$(BINDIR)/xcp"

clean:
	$(CARGO) clean
