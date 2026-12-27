# Rain shell integration for bash 3.2 and later.
#
# Rain starts bash with this file as its rcfile. It loads the user's login
# files first, then installs hooks that tell Rain where each command begins
# and ends.

if [ -r /etc/profile ]; then . /etc/profile; fi
for _rain_file in ~/.bash_profile ~/.bash_login ~/.profile; do
  if [ -r "$_rain_file" ]; then . "$_rain_file"; break; fi
done
unset _rain_file

if [[ $- == *i* && -n "$RAIN_TOKEN" ]]; then
  _rain_token=$RAIN_TOKEN
  # Programs must not learn the token, or their output could forge marks.
  unset RAIN_TOKEN
  _rain_env= _rain_names= _rain_at_prompt=

  _rain_send() {
    builtin printf '\e]6973;%s;%s\a' "$_rain_token" "$1" >/dev/tty
  }

  # Percent-encodes what can't travel inside the sequence. Sets REPLY.
  _rain_encode() {
    REPLY=${1//\%/%25}
    REPLY=${REPLY//;/%3B}
    REPLY=${REPLY//$'\n'/%0A}
    REPLY=${REPLY//$'\r'/%0D}
    REPLY=${REPLY//$'\e'/%1B}
    REPLY=${REPLY//$'\a'/%07}
    REPLY=${REPLY//$'\x18'/%18}
    REPLY=${REPLY//$'\x1a'/%1A}
  }

  _rain_precmd() {
    local code=$? REPLY state
    _rain_at_prompt=
    state="$PATH|$VIRTUAL_ENV|$CONDA_DEFAULT_ENV"
    if [[ "$state" != "$_rain_env" ]]; then
      _rain_env=$state
      _rain_encode "$PATH"; state="PATH=$REPLY"
      _rain_encode "$VIRTUAL_ENV"; state="$state;VIRTUAL_ENV=$REPLY"
      _rain_encode "$CONDA_DEFAULT_ENV"; state="$state;CONDA_DEFAULT_ENV=$REPLY"
      _rain_send "E;$state"
    fi
    if [[ -z "$_rain_names" ]]; then
      _rain_names=1
      _rain_encode "$(
        alias | sed -n "s/^alias \([^=]*\)='\(.*\)'\$/a \1 \2/p"
        compgen -A function | grep -v '^_' | sed 's/^/f /'
        compgen -b | sed 's/^/b /'
      )"
      _rain_send "N;$REPLY"
    fi
    _rain_encode "$PWD"
    _rain_send "P;$code;$REPLY"
    return $code
  }

  # Runs last, so the DEBUG trap ignores the prompt's own commands.
  _rain_prompt_done() {
    [[ "$PS1" == *';R;start'* ]] || PS1="$PS1"'\[\e]6973;'"$_rain_token"';R;start\a\]'
    [[ "$PS2" == *';R;cont'* ]] || PS2="$PS2"'\[\e]6973;'"$_rain_token"';R;cont\a\]'
    _rain_at_prompt=1
  }

  _rain_debug() {
    # The prompt's own commands start here. After an empty line or a subshell
    # the flag is still set.
    if [[ "$BASH_COMMAND" == _rain_precmd* ]]; then _rain_at_prompt=; fi
    if [[ -n "$_rain_at_prompt" && -z "$COMP_LINE" && "$BASH_COMMAND" != _rain_* ]]; then
      _rain_at_prompt=
      local REPLY
      _rain_encode "$BASH_COMMAND"
      _rain_send "X;$REPLY"
    fi
  }

  PROMPT_COMMAND="_rain_precmd${PROMPT_COMMAND:+; ${PROMPT_COMMAND%;}}; _rain_prompt_done"
  # Without functrace the trap doesn't fire for `( commands )`.
  set -o functrace
  trap '_rain_debug' DEBUG
  bind '"\e[6973~": kill-whole-line' 2>/dev/null
  bind '"\e[6974~": clear-screen' 2>/dev/null
  bind '"\e[6978~": beginning-of-line' 2>/dev/null
  bind '"\e[6979~": end-of-line' 2>/dev/null
  bind '"\e[6980~": backward-word' 2>/dev/null
  bind '"\e[6981~": forward-word' 2>/dev/null
  bind '"\e[6982~": kill-whole-line' 2>/dev/null
  bind '"\e[6983~": kill-line' 2>/dev/null
  bind '"\e[6984~": kill-word' 2>/dev/null
  bind '"\e[6985~": undo' 2>/dev/null
  # Most servers have no terminfo entry for xterm-ghostty.
  if ! declare -F ssh >/dev/null && ! alias ssh >/dev/null 2>&1; then
    ssh() { TERM=xterm-256color command ssh "$@"; }
  fi
fi
