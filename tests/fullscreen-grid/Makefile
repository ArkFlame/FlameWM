# Fullscreen grid fixtures. Plain cc + wayland-scanner; no cargo. Output: build/ (gitignored).
CC ?= cc
CFLAGS ?= -O2 -Wall -Wextra -Wno-unused-parameter -std=gnu11
HERE := $(dir $(abspath $(lastword $(MAKEFILE_LIST))))
SRC := $(HERE)src
GEN := $(HERE)gen
BUILD := $(HERE)build
WP := $(shell pkg-config --variable=pkgdatadir wayland-protocols)
X11_PKGS := x11 xtst xrandr xi

GEN_HDRS := $(GEN)/viewporter-client-protocol.h $(GEN)/xdg-shell-client-protocol.h \
            $(GEN)/pointer-constraints-unstable-v1-client-protocol.h \
            $(GEN)/relative-pointer-unstable-v1-client-protocol.h
GEN_SRCS := $(GEN)/viewporter-protocol.c $(GEN)/xdg-shell-protocol.c \
            $(GEN)/pointer-constraints-unstable-v1-protocol.c \
            $(GEN)/relative-pointer-unstable-v1-protocol.c

.PHONY: all clean
all: $(BUILD)/fsgrid-x11 $(BUILD)/fsgrid-wayland $(BUILD)/fsgrid-inject

# Protocol glue: one explicit recipe per protocol (wayland-protocols 1.49 layout).
define PROTO_RULE
$(GEN)/$(1)-client-protocol.h: $(2)
	@mkdir -p $(GEN)
	wayland-scanner client-header $$< $$@
$(GEN)/$(1)-protocol.c: $(2)
	@mkdir -p $(GEN)
	wayland-scanner private-code $$< $$@
endef
$(eval $(call PROTO_RULE,viewporter,$(WP)/stable/viewporter/viewporter.xml))
$(eval $(call PROTO_RULE,xdg-shell,$(WP)/stable/xdg-shell/xdg-shell.xml))
$(eval $(call PROTO_RULE,pointer-constraints-unstable-v1,$(WP)/unstable/pointer-constraints/pointer-constraints-unstable-v1.xml))
$(eval $(call PROTO_RULE,relative-pointer-unstable-v1,$(WP)/unstable/relative-pointer/relative-pointer-unstable-v1.xml))

$(BUILD)/fsgrid-x11: $(SRC)/fsgrid-x11.c $(SRC)/fsgrid_common.h
	@mkdir -p $(BUILD)
	$(CC) $(CFLAGS) -I$(SRC) $(shell pkg-config --cflags $(X11_PKGS)) -o $@ $< \
	  $(shell pkg-config --libs $(X11_PKGS)) -lm

$(BUILD)/fsgrid-wayland: $(SRC)/fsgrid-wayland.c $(SRC)/fsgrid_common.h $(GEN_HDRS) $(GEN_SRCS)
	@mkdir -p $(BUILD)
	$(CC) $(CFLAGS) -I$(SRC) -I$(HERE) $(shell pkg-config --cflags wayland-client) -o $@ \
	  $(SRC)/fsgrid-wayland.c $(GEN_SRCS) $(shell pkg-config --libs wayland-client)

$(BUILD)/fsgrid-inject: $(SRC)/fsgrid-inject.c
	@mkdir -p $(BUILD)
	$(CC) $(CFLAGS) $(shell pkg-config --cflags x11 xtst) -o $@ $< $(shell pkg-config --libs x11 xtst)

clean:
	rm -rf $(BUILD) $(GEN)
