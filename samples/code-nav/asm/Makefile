# Each .s is assembled to its own .o with -g and the .o files are kept:
# lldb reads the line tables from them (on macOS, building and linking in one
# step makes dsymutil drop the line tables of assembly files).

shop: main.o pricing.o
	clang -g -o $@ main.o pricing.o

%.o: %.s
	clang -g -c -o $@ $<

.PHONY: clean
clean:
	rm -rf shop shop.dSYM *.o
