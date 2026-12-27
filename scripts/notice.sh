#!/bin/sh
# Writes NOTICE: everything built into the app, with its license.
set -eu
cd "$(dirname "$0")/.."
{
	cat <<'END'
boomzip, Copyright (c) 2026 d-lundy. Its source code is at https://github.com/d-lundy/boomzip

boomzip is free software: you can redistribute it and/or modify it under the terms of version 3 of the
GNU General Public License as published by the Free Software Foundation. It comes without any warranty.
The file LICENSE has the full text.

Additional permission under GNU GPL version 3 section 7: If you modify boomzip, or any covered work, by
linking or combining it with UnRAR (or a modified version of UnRAR), containing parts covered by the terms
of UnRAR's license, the licensors of boomzip grant you additional permission to convey the resulting work.

END
	echo "boomzip includes these open-source libraries from crates.io, unmodified."
	echo "Written by scripts/notice.sh. Run it again after changing a dependency."
	echo
	for system in aarch64-apple-darwin x86_64-pc-windows-msvc x86_64-unknown-linux-gnu; do
		cargo tree --locked --target $system --edges normal,no-proc-macro \
			--prefix none --format '{p} | {l} | {r}'
	done | sed 's/ (\*)$//' | grep -v '^boomzip \|^boomdesign ' | sort -u
	echo
	cat <<'END'
RAR files are opened with UnRAR (https://www.rarlab.com), which is inside unrar_sys. Its license says:
"UnRAR source code may be used in any software to handle RAR archives without limitations free of charge,
but cannot be used to develop RAR (WinRAR) compatible archiver and to re-create RAR compression algorithm,
which is proprietary. Distribution of modified UnRAR source code in separate form or as a part of other
software is permitted, provided that full text of this paragraph, starting from "UnRAR source code" words,
is included in license, or in documentation if license is not available, and in source code comments of
resulting package."
END
	echo
	echo "Icons from Lucide (https://lucide.dev), ISC License, Copyright (c) Lucide Contributors."
} >NOTICE
