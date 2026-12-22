# Pinned EPANET reference build.
# The flags are part of the reference: changing them can change results bit for bit
# (e.g. GCC contracts a*b+c into FMA by default when -march allows FMA).
CC       ?= gcc
PIN_FLAGS ?= -O2 -ffp-contract=off -fno-fast-math -fexcess-precision=standard
BUILD     ?= build
COMMIT    = 57d8bd8ad60e89b57f2a1ac591f05c8e13589866
SRC       = epanet-src
INST      = $(BUILD)/epanet-inst
DEFS      = -DORACLE_CFLAGS='"$(PIN_FLAGS)"' -DEPANET_COMMIT='"$(COMMIT)"'

all: $(BUILD)/epanet-oracle $(BUILD)/epanet-oracle-iter $(BUILD)/epanet-bench

$(SRC)/src/epanet.c:
	./fetch_epanet.sh

$(BUILD)/pristine.a: $(SRC)/src/epanet.c
	@mkdir -p $(BUILD)/obj-p
	cd $(BUILD)/obj-p && $(CC) $(PIN_FLAGS) -I$(CURDIR)/$(SRC)/include -I$(CURDIR)/$(SRC)/src -c $(CURDIR)/$(SRC)/src/*.c $(CURDIR)/$(SRC)/src/util/*.c
	ar rcs $@ $(BUILD)/obj-p/*.o

$(INST)/src/hydsolver.c: $(SRC)/src/epanet.c patches/iter-hook.patch
	rm -rf $(INST) && mkdir -p $(BUILD) && cp -r $(SRC) $(INST) && rm -rf $(INST)/.git
	cd $(INST) && patch -s -p1 < $(CURDIR)/patches/iter-hook.patch

$(BUILD)/instrumented.a: $(INST)/src/hydsolver.c
	@mkdir -p $(BUILD)/obj-i
	cd $(BUILD)/obj-i && $(CC) $(PIN_FLAGS) -I$(CURDIR)/$(INST)/include -I$(CURDIR)/$(INST)/src -c $(CURDIR)/$(INST)/src/*.c $(CURDIR)/$(INST)/src/util/*.c
	ar rcs $@ $(BUILD)/obj-i/*.o

$(BUILD)/epanet-oracle: src/oracle.c src/model_dump.c $(BUILD)/pristine.a
	$(CC) $(PIN_FLAGS) $(DEFS) -DORACLE_VARIANT='"pristine"' -I$(SRC)/include -I$(SRC)/src src/oracle.c $(BUILD)/pristine.a -lm -o $@

$(BUILD)/epanet-oracle-iter: src/oracle.c src/model_dump.c $(BUILD)/instrumented.a
	$(CC) $(PIN_FLAGS) $(DEFS) -DORACLE_VARIANT='"instrumented"' -DORACLE_INSTRUMENTED -I$(INST)/include -I$(INST)/src src/oracle.c $(BUILD)/instrumented.a -lm -o $@

# Timing harness (M9): the same pristine library and flags, no dump.
$(BUILD)/epanet-bench: src/bench.c $(BUILD)/pristine.a
	$(CC) $(PIN_FLAGS) -I$(SRC)/include -I$(SRC)/src src/bench.c $(BUILD)/pristine.a -lm -o $@

clean:
	rm -rf build build-*

.PHONY: all clean
