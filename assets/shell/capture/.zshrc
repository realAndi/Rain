# Rain's completion helper.
#
# Rain keeps one hidden interactive zsh running this file and asks it what Tab
# would offer. zsh's completion functions hand their results to `compadd`, so
# replacing that with a function that writes them down is enough.
#
# That function is based on zsh-capture-completion by Vincent Breitmoser (MIT,
# https://github.com/Valodim/zsh-capture-completion).
#
# Protocol: Rain writes "<number>\n<directory>\n<line>" to $RAIN_CAPTURE/request and sends
# Ctrl-T. The answer is $RAIN_CAPTURE/response, one "<match>\x1f<description>"
# per line, followed by \x1e on the terminal when it is complete. The number in
# front of the directory comes back as the first line of the answer.

PROMPT= RPROMPT= PS2=
unset HISTFILE zle_bracketed_paste
unsetopt prompt_sp prompt_cr beep monitor
KEYTIMEOUT=1

[[ -z "$RAIN_FPATH" ]] || fpath=( ${(s.:.)RAIN_FPATH} )
autoload -Uz compinit
compinit -u -C -d "$RAIN_CAPTURE_DUMP"
# Homebrew's git installs a completion without descriptions over zsh's own.
() {
  local own
  for own in /usr/share/zsh/$ZSH_VERSION/functions/_git ${HOMEBREW_PREFIX:-/opt/homebrew}/opt/zsh/share/zsh/functions/_git; do
    [[ -r $own ]] || continue
    unfunction _git 2>/dev/null
    autoload -Uz $own
    compdef _git git
    return
  done
}

zstyle ':completion:*' verbose yes
zstyle ':completion:*' list-grouped false
zstyle ':completion:*' insert-tab false
zstyle ':completion:*' list-separator ''
zstyle ':completion:*' matcher-list ''
zstyle ':completion:*' completer _complete
# Many functions ask for confirmation before running a slow command.
zstyle ':completion:*' use-cache yes
zstyle ':completion:*' cache-path "$RAIN_CAPTURE/cache"

compadd() {
  # Calls that only filter an array aren't adding matches.
  if [[ ${@[1,(i)(-|--)]} == *-(O|A|D)\ * ]]; then
    builtin compadd "$@"
    return $?
  fi
  emulate -L zsh
  setopt extended_glob
  local -a hits words
  local -a prefix hidden_prefix ignored_prefix
  local source
  integer at=${@[(i)-d]} i
  if (( at < $# )); then
    source=${@[at+1]}
    if [[ $source == \(* ]]; then
      eval "words=$source"
    else
      words=( "${(@P)source}" )
    fi
  fi
  builtin compadd -A hits -D words "$@"
  zparseopts -D -E -a ignored_prefix P:=prefix p:=hidden_prefix i:=ignored_prefix 2>/dev/null
  local head="$IPREFIX${ignored_prefix[2]}${prefix[2]}${hidden_prefix[2]}" hit text
  for (( i = 1; i <= $#hits; i++ )); do
    hit=${hits[i]} text=${words[i]}
    # Descriptions arrive as "match   description".
    text=${${text#"$hit"}##[[:space:]]#(--[[:space:]]##|)}
    # Some functions add the space after a word themselves.
    hit=${${(Q)${:-$head$hit}}%% #}
    print -rn -u $_rain_out -- "$hit"$'\x1f'"${text//$'\n'/ }"$'\n'
  done
  return $(( $#hits == 0 ))
}

_rain_main() {
  _main_complete
  # Nothing may be inserted or listed here.
  compstate[insert]= compstate[list]=
}
zle -C _rain_menu list-choices _rain_main

_rain_capture() {
  local number directory line
  { IFS= read -r number; IFS= read -r directory; IFS= read -r -d '' line } < "$RAIN_CAPTURE/request"
  builtin cd -q -- "$directory" 2>/dev/null
  integer -g _rain_out
  exec {_rain_out}>"$RAIN_CAPTURE/response"
  print -r -u $_rain_out -- "$number"
  BUFFER=$line CURSOR=$#line
  { zle _rain_menu } 2>/dev/null
  exec {_rain_out}>&-
  BUFFER= CURSOR=0
  print -n $'\x1e' >/dev/tty
}
zle -N _rain_capture
bindkey -e
bindkey '^T' _rain_capture
_rain_ready() { print -n $'\x1e' >/dev/tty; zle -D zle-line-init }
zle -N zle-line-init _rain_ready
