#!/bin/sh
# Links the Linux app without the tables for unwinding of the Rust code. A panic ends the program, so
# nobody reads them, but the compiler writes one for every function: together 2 MB. UnRAR is C++ and
# throws, so its files keep theirs.
set -eu
for file; do
	case $file in
	*.rcgu.o) objcopy --remove-section .eh_frame --remove-section .rela.eh_frame "$file" ;;
	esac
done
exec cc "$@"
