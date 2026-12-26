# What runs on the server for as long as the connection stands: a POSIX sh, nothing installed.
# `loop_command` in lib.rs sends it without these comments and the indents; `answer.rs` reads what
# it says. A word that comes from the app is `_` and its bytes in printf's `\0ooo`, so none of them
# is ever a part of a command.

set -f
export LC_ALL=C GIT_TERMINAL_PROMPT=0 GIT_EDITOR=true GIT_SEQUENCE_EDITOR=true
export SSH_ASKPASS_REQUIRE=never
unset CDPATH DISPLAY WAYLAND_DISPLAY @REPO@

# Whole folders alone: a program is looked for after the change into a checkout, whose own `git` a
# `.` in PATH would find.
v=$PATH:@FOLDERS@
P=
IFS=:
for v in $v; do
  case $v in /*) P=$P:$v ;; esac
done
IFS=' '
export PATH="${P#:}"

d=$(mktemp -d 2>/dev/null) || d=$(mktemp -d /tmp/trunkr.XXXXXX 2>/dev/null) || {
  printf '\ntrunkr-runner no-tmp\n'
  exit 1
}
trap 'rm -rf "$d"' EXIT
trap 'exit 1' HUP INT PIPE TERM

# What puts a program into a group of its own. Without it the shell does, where it can: a zsh ends when
# it is asked to and has no terminal.
o= j=
if command -v setsid >/dev/null 2>&1; then
  o=setsid
elif (set -m) 2>/dev/null; then
  j=1
fi

# The word $1 as it was, into v. The `_` at its end keeps a line break there.
word() {
  v=$(printf %b_ "${1#_}")
  v=${v%_}
}

# Ends the program that runs with all it started (a hook, an ssh): git takes its locks back on the
# first signal. Where there is no such group it is the program alone. Not named `end`, which is a word
# of the language where the server's `sh` is a zsh.
end_job() {
  [ -s "$d/pid" ] || return
  read -r q <"$d/pid"
  kill -TERM "-$q" || kill -TERM "$q"
  for v in 1 2 3; do
    kill -0 "-$q" || kill -0 "$q" || return
    sleep 1
  done
  kill -9 "-$q" || kill -9 "$q"
}

# One request: number, most bytes to send, whether the end of them, stdin or `-`, folder, program,
# how many variables, these, the arguments. The answer: number, exit code or why there is none,
# bytes of stdout and of stderr that follow, bytes there were on stdout.
job() {
  n=$1 m=$2 t=$3 i=$4 f=$5 g=$6 e=$7
  shift 7
  # What an ended one left running still has the files of its own time.
  rm -f "$d/in" "$d/out" "$d/err"
  case $i in
    -) i=/dev/null ;;
    *)
      printf %b "${i#_}" >"$d/in" || {
        printf '%s tmp 0 0 0\n' "$n"
        return
      }
      i=$d/in
      ;;
  esac
  k=$#
  while [ "$k" -gt 0 ]; do
    word "$1"
    shift
    k=$((k-1))
    if [ "$e" -gt 0 ]; then
      # The ssh that the server's administrator chose for git stays.
      case $v in
        GIT_SSH_COMMAND=*) [ -n "${GIT_SSH_COMMAND-}${GIT_SSH-}" ] || export "$v" ;;
        *) export "$v" ;;
      esac
      e=$((e-1))
    else
      set -- "$@" "$v"
    fi
  done
  word "$f"
  cd "$v" 2>/dev/null || {
    printf '%s folder 0 0 0\n' "$n"
    return
  }
  case $g in
    agents)
      # The user's own shell knows where they are: it reads the files that set its PATH.
      q=
      for v in "$@"; do
        case $v in
          ''|-*|*[!A-Za-z0-9._-]*) ;;
          *) q="$q command -v $v >/dev/null 2>&1 && echo $v;" ;;
        esac
      done
      set -- "${SHELL:-sh}" -lic "echo trunkr-agents; $q echo trunkr-agents-end"
      ;;
    git|gh|tmux)
      case $(command -v "$g") in
        /*) ;;
        *)
          printf '%s program 0 0 0\n' "$n"
          return
          ;;
      esac
      [ "$g" = gh ] && unset @GH@
      set -- "$g" "$@"
      ;;
    *) return ;;
  esac
  [ "$j" ] && set -m 2>/dev/null
  $o "$@" <"$i" >"$d/out" 2>"$d/err" &
  p=$!
  [ "$j" ] && set +m
  echo "$p" >"$d/pid"
  wait "$p"
  c=$?
  rm -f "$d/pid"
  # Something it left running may still write: no more goes out than was said.
  a=$(($(wc -c <"$d/out")))
  b=$(($(wc -c <"$d/err")))
  x=$a
  [ "$x" -gt "$m" ] && x=$m
  [ "$b" -gt "$m" ] && b=$m
  printf '%s %s %s %s %s\n' "$n" "$c" "$x" "$b" "$a"
  if [ "$x" -gt 0 ]; then
    if [ "$t" = 1 ]; then
      tail -c "$x" "$d/out" | head -c "$x"
    else
      head -c "$x" "$d/out"
    fi
  fi
  [ "$b" -gt 0 ] && head -c "$b" "$d/err"
}

# With the server's own time: what tmux tells of its terminals is by that clock.
printf '\ntrunkr-runner 1 %s %s\n' "$(date +%s 2>/dev/null)" "$(uname -s)"
# Beside the job, so that the end of the connection, or a `stop`, reaches what runs. The folder is in
# one that every user of the server writes to: gone or not ours any more (a sweep of /tmp), it is
# over, and the next connection makes its own.
while read -r l; do
  set -- $l
  case $1 in
    stop) end_job 2>/dev/null ;;
    [1-9]*)
      [ -d "$d" ] && [ ! -L "$d" ] && [ -O "$d" ] || exit 1
      job "$@" </dev/null &
      ;;
  esac
done
end_job 2>/dev/null
wait
