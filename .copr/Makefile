# Used by Fedora Copr's "make_srpm" build method:
#   make -f .copr/Makefile srpm outdir=<dir> spec=<spec>
# The RPM build itself downloads the crates in Cargo.lock (networking on).

TOP     := $(abspath $(dir $(lastword $(MAKEFILE_LIST)))/..)
outdir  ?= $(TOP)/dist
NAME    := ouroboros
VERSION := $(shell sed -n 's/^version = "\(.*\)"/\1/p' $(TOP)/Cargo.toml | head -1)
SPEC    := $(TOP)/packaging/$(NAME).spec

srpm:
	dnf -y install git-core rpm-build
	git config --global --add safe.directory '*'
	mkdir -p $(outdir)
	git -C $(TOP) archive --format=tar.gz --prefix=$(NAME)-$(VERSION)/ \
		-o $(outdir)/$(NAME)-$(VERSION).tar.gz HEAD
	rpmbuild -bs $(SPEC) \
		--define "pkg_version $(VERSION)" \
		--define "_sourcedir $(outdir)" \
		--define "_srcrpmdir $(outdir)"

.PHONY: srpm
