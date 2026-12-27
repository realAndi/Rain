# Rain's integration for zsh: hooks that tell Rain where each command begins and
# ends, and what is being typed.
#
# Rain points ZDOTDIR at the folder of this file, so zsh reads it in place of
# the user's .zshenv. ZDOTDIR is put right before anything of the user runs. zsh
# then finds the later startup files by itself, and none need a stand-in here.

if [[ -o interactive && -n ${RAIN_TOKEN-} ]]; then
  # Programs must not learn the token, or their output could forge marks. Two
  # steps, because ALL_EXPORT would export it again on assignment.
  _rain_token=$RAIN_TOKEN
  typeset +x _rain_token

  # Functions defined under "emulate -c" always run with zsh's default options,
  # whatever the user sets later. The outer function is only there because the
  # body can't be quoted into a string.
  _rain_define() {
    _rain_start() {
      # Kept as arguments, since functions called from here see local variables.
      builtin set -- $? $precmd_functions

      # A startup file that waits in the line editor makes scheduled commands
      # run too early. Only at the prompt is nothing else going on around them.
      if [[ $zsh_eval_context[1] != sched ]]; then
        builtin sched +1 '\_rain_start && \:'
        return $1
      fi
      builtin unfunction _rain_start

      # Variables the body sets out here need "typeset -g" to outlive this call.
      builtin typeset -g _rain_env= _rain_names=

      _rain_send() {
        builtin print -rn -- $'\e]6973;'"$_rain_token;$1"$'\a' 2>/dev/null >/dev/tty
      }

      # Percent-encodes what can't travel inside the sequence. Sets REPLY.
      _rain_encode() {
        builtin emulate -L zsh
        REPLY="${1//\%/%25}"
        REPLY="${REPLY//;/%3B}"
        REPLY="${REPLY//$'\n'/%0A}"
        REPLY="${REPLY//$'\r'/%0D}"
        REPLY="${REPLY//$'\e'/%1B}"
        REPLY="${REPLY//$'\a'/%07}"
        REPLY="${REPLY//$'\x18'/%18}"
        REPLY="${REPLY//$'\x1a'/%1A}"
      }

      _rain_precmd() {
        builtin local code=$? REPLY state
        builtin emulate -L zsh
        # What completion needs to know, sent only when it changed.
        state="$PATH|$VIRTUAL_ENV|$CONDA_DEFAULT_ENV|$FPATH"
        if [[ "$state" != "$_rain_env" ]]; then
          _rain_env="$state"
          _rain_encode "$PATH"; state="PATH=$REPLY"
          _rain_encode "$VIRTUAL_ENV"; state+=";VIRTUAL_ENV=$REPLY"
          _rain_encode "$CONDA_DEFAULT_ENV"; state+=";CONDA_DEFAULT_ENV=$REPLY"
          _rain_encode "$FPATH"; state+=";FPATH=$REPLY"
          _rain_send "E;$state"
        fi
        state="${#aliases}|${#functions}|${#galiases}"
        if [[ "$state" != "$_rain_names" ]]; then
          _rain_names="$state"
          builtin local name list=
          for name in "${(@k)aliases}"; do list+="a $name ${aliases[$name]//$'\n'/ }"$'\n'; done
          for name in "${(@k)functions}"; do
            [[ "$name" == [_.+-]* || "$name" == *[^[:alnum:]_.:-]* ]] || list+="f $name"$'\n'
          done
          for name in "${(@k)builtins}"; do list+="b $name"$'\n'; done
          _rain_encode "$list"
          _rain_send "N;$REPLY"
        fi
        _rain_encode "$PWD"
        _rain_send "P;$code;$REPLY"
      }

      _rain_preexec() {
        builtin local REPLY
        _rain_encode "${1:-$3}"
        _rain_send "X;$REPLY"
      }

      # Keys typed while a command ran are waiting in the terminal. Handing them
      # over before saying the prompt is ready means zsh never acts on them.
      _rain_line_init() {
        if [[ "$CONTEXT" == start ]]; then
          builtin local key typed= REPLY
          while builtin read -t 0 -k 1 key 2>/dev/null; do typed+="$key"; done
          if [[ -n "$typed" ]]; then
            _rain_encode "$typed"
            _rain_send "B;$REPLY"
          fi
        fi
        _rain_send "R;$CONTEXT"
        _rain_line L
      }
      _rain_line_finish() { _rain_send "F" }

      # Says what is being typed, so Rain can suggest the rest of it when the
      # line is edited here. Takes the kind of mark, and what to say if there is
      # no single line to tell about.
      _rain_line() {
        builtin emulate -L zsh
        builtin local REPLY other=
        if [[ "$CONTEXT" != start || -n "$PREBUFFER" ]] || (( $#BUFFER > 4000 )); then
          _rain_send "$1"
          return
        fi
        # Another plugin shows a suggestion of its own.
        [[ -z "$POSTDISPLAY" ]] || other=1
        _rain_encode "$BUFFER"
        _rain_send "$1;$CURSOR;$other;$REPLY"
      }
      _rain_line_redraw() { _rain_line L }
      _rain_line_asked() { _rain_line A }

      # Changes the line for Rain. The cursor, the old line and the new one
      # follow the key. A line that is no longer the old one is left alone.
      _rain_edit() {
        builtin emulate -L zsh
        builtin local key text= REPLY
        while builtin read -k 1 key && [[ "$key" != $'\a' ]]; do text+="$key"; done
        builtin local -a parts
        parts=("${(@s:;:)text}")
        _rain_decode "$parts[2]"
        [[ "$REPLY" == "$BUFFER" ]] || return 0
        _rain_decode "$parts[3]"
        BUFFER="$REPLY" CURSOR="$parts[1]"
      }

      # Undoes _rain_encode for the characters Rain encodes. Sets REPLY.
      _rain_decode() {
        builtin local newline=$'\n' tab=$'\t'
        REPLY="${1//\%0A/$newline}"
        REPLY="${REPLY//\%09/$tab}"
        REPLY="${REPLY//\%3B/;}"
        REPLY="${REPLY//\%25/%}"
      }

      # Empties the line, whatever the keymap, so Rain can paste a command.
      _rain_clear() {
        BUFFER= CURSOR=0
        [[ "$KEYMAP" != vicmd ]] || zle -K viins
      }

      # Runs once, after all of the user's startup files.
      _rain_setup() {
        builtin typeset -ga precmd_functions preexec_functions
        precmd_functions=(_rain_precmd $precmd_functions)
        preexec_functions=(_rain_preexec $preexec_functions)
        builtin autoload -Uz add-zle-hook-widget
        add-zle-hook-widget line-init _rain_line_init
        add-zle-hook-widget line-finish _rain_line_finish
        add-zle-hook-widget line-pre-redraw _rain_line_redraw
        builtin zle -N _rain_clear
        builtin zle -N _rain_edit
        builtin zle -N _rain_line_asked
        builtin local map
        for map in emacs viins vicmd; do
          builtin bindkey -M $map $'\e[6973~' _rain_clear
          builtin bindkey -M $map $'\e[6974~' clear-screen
          builtin bindkey -M $map $'\e[6975~' send-break
          builtin bindkey -M $map $'\e[6976~' _rain_edit
          builtin bindkey -M $map $'\e[6977~' _rain_line_asked
          builtin bindkey -M $map $'\e[6978~' beginning-of-line
          builtin bindkey -M $map $'\e[6979~' end-of-line
          builtin bindkey -M $map $'\e[6980~' backward-word
          builtin bindkey -M $map $'\e[6981~' forward-word
          builtin bindkey -M $map $'\e[6982~' kill-whole-line
          builtin bindkey -M $map $'\e[6983~' kill-line
          builtin bindkey -M $map $'\e[6984~' kill-word
          builtin bindkey -M $map $'\e[6985~' undo
        done
        # Most servers have no terminfo entry for xterm-ghostty.
        if (( ! $+functions[ssh] && ! $+aliases[ssh] )); then
          ssh() { TERM=xterm-256color builtin command ssh "$@" }
        fi
      }

      # If a user's hook failed, the prompt is on the screen already. This makes
      # the line editor draw it again.
      builtin zle && builtin zle -I

      _rain_setup

      # The hooks for the first prompt have already run, so new ones missed it.
      local _rain_start_hook
      for _rain_start_hook in ${precmd_functions:|argv}; do
        () { return $1 } $1
        $_rain_start_hook
      done

      # zsh would print its "no newline" mark into a command's output. This is
      # scheduled too, because options changed in here don't last.
      builtin sched 1 "\\unsetopt prompt_sp; (\\exit $1) && \\:"

      # The user's prompt may show the status of the last startup file.
      return $1
    }
  }
  emulate -R zsh -c _rain_define
  unfunction _rain_define

  # A scheduled command runs after the precmd hooks and before the prompt is
  # drawn. It isn't in any variable that a startup file might replace. The time
  # is in 1970, so it is due at once. Backslashes keep aliases away, and "&&"
  # keeps a failed status from setting off ERR_EXIT or a ZERR trap.
  sched 1 '\_rain_start && \:'
fi

if (( ${+RAIN_ZDOTDIR} )); then
  export ZDOTDIR=$RAIN_ZDOTDIR
else
  unset ZDOTDIR
fi
unset RAIN_ZDOTDIR RAIN_TOKEN

# This must stay the last command: the user's file can leave aliases and options
# behind that change what later lines mean. An empty ZDOTDIR isn't replaced by
# HOME, because zsh doesn't do that either.
if [[ -r ${ZDOTDIR-$HOME}/.zshenv || -r ${ZDOTDIR-$HOME}/.zshenv.zwc ]]; then
  source "${ZDOTDIR-$HOME}/.zshenv"
fi
