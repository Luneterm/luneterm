#!/bin/sh
# Print the demo screen of the README pictures: coloured ls, the 16 colours, text styles, underline
# styles, wide characters, an emoji, icons and ligature sequences. To check rendering by eye:
#
#   scripts/demo-screen.sh        (run `clear` first for a clean picture)
#
# Needs a UTF-8 terminal. The ls runs in a temporary folder that is removed again.
set -eu

dir="$(mktemp -d "${TMPDIR:-/tmp}/demo-screen.XXXXXX")"
trap 'rm -rf "$dir"' EXIT
mkdir "$dir/Documents" "$dir/Downloads" "$dir/Projects"

prompt() { printf '\033[1;92mluneterm\033[0m \033[94m~ %%\033[0m %s\n' "$1"; }

prompt 'ls --color'
# Fixed columns: ls prints one name per line when its output is not a terminal.
(cd "$dir" && ls -C --color=always)
prompt 'demo'

printf '\nfg '
for c in 30 31 32 33 34 35 36 37 90 91 92 93 94 95 96 97; do printf '\033[%sm██' "$c"; done
printf '\033[0m\nbg '
for c in 40 41 42 43 44 45 46 47 100 101 102 103 104 105 106 107; do printf '\033[%sm  ' "$c"; done
printf '\033[0m\n\n'

printf '\033[1mbold\033[0m \033[2mdim\033[0m \033[7minverse\033[0m \033[9mstrike\033[0m \033[53moverline\033[0m\n'
printf 'underline'
for u in 1 2 3 4 5; do printf ' \033[4:%smabcd\033[0m' "$u"; done
printf '\n\nwide 你好  emoji 🙂\n\n'

# Nerd Font icons as UTF-8 bytes: U+F015 home, U+F07B folder, U+F013 gear, U+E0A0 branch.
printf '\033[95m\357\200\225 \357\201\273 \357\200\223 \356\202\240 main\033[0m ❯ ls\n\n'

printf '%s\n' 'ligatures -> => != === <!-- |> ::'
printf 'colour    \033[91m-\033[0m%s\n\n' '> => != === <!-- |> ::'
