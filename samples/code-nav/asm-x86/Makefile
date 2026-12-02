shop: main.o pricing.o
	cc -g -o $@ main.o pricing.o

%.o: %.asm
	nasm -f elf64 -g -F dwarf -o $@ $<

.PHONY: clean
clean:
	rm -f shop *.o
