# Builds libpulse.so.0 for native host or ARMv7 (Y2Linux)
CC ?= gcc
CFLAGS ?= -O2 -Wall -Wextra -fPIC
LDFLAGS ?= -shared -Wl,-soname,libpulse.so.0
LIBS ?= -ldl -lpthread -lm
OUT ?= libpulse.so.0

all: $(OUT)

$(OUT): pulse_shim.c
	$(CC) $(CFLAGS) $(LDFLAGS) -o $(OUT) pulse_shim.c $(LIBS)

arm32:
	arm-linux-gnueabihf-gcc -O2 -Wall -Wextra -fPIC -mtune=cortex-a7 -mfpu=neon-vfpv4 -mfloat-abi=hard \
		-shared -Wl,-soname,libpulse.so.0 -o libpulse-arm32.so.0 pulse_shim.c -ldl -lpthread -lm

clean:
	rm -f libpulse.so.0 libpulse-arm32.so.0
