# Used by Fedora Copr's "make_srpm" build method:
#   make -f .copr/Makefile srpm outdir=<dir> spec=<spec>
# The Rust crates are downloaded here and put in the source RPM, so the build
# itself runs offline.

TOP     := $(abspath $(dir $(lastword $(MAKEFILE_LIST)))/..)
outdir  ?= $(TOP)/dist
NAME    := ouroboros
VERSION := $(shell sed -n 's/^version = "\(.*\)"/\1/p' $(TOP)/Cargo.toml | head -1)
SPEC    := $(TOP)/packaging/$(NAME).spec

srpm:
	dnf -y install git-core rpm-build cargo python3 xz
	git config --global --add safe.directory '*'
	mkdir -p $(outdir)
	rm -rf $(outdir)/vendor-work && mkdir -p $(outdir)/vendor-work
	cd $(TOP) && cargo vendor --locked $(outdir)/vendor-work/vendor \
		| sed 's|directory = ".*"|directory = "vendor"|' > $(outdir)/vendor-work/vendor-config.toml
	cd $(TOP) && python3 packaging/trim-vendor.py . $(outdir)/vendor-work/vendor
	tar -cJf $(outdir)/$(NAME)-vendor-$(VERSION).tar.xz -C $(outdir)/vendor-work vendor vendor-config.toml
	git -C $(TOP) archive --format=tar.gz --prefix=$(NAME)-$(VERSION)/ \
		-o $(outdir)/$(NAME)-$(VERSION).tar.gz HEAD
	rm -rf $(outdir)/vendor-work
	rpmbuild -bs $(SPEC) \
		--define "pkg_version $(VERSION)" \
		--define "_sourcedir $(outdir)" \
		--define "_srcrpmdir $(outdir)"

.PHONY: srpm
