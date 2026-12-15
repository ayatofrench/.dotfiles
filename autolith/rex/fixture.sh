#!/bin/sh
set -eu
[ "$1" = api ] && [ "$2" = call ] && [ "$3" = --autostart=false ] && [ "$4" = --timeout=10s ] || exit 2
shift 4
case "$*" in
  'session.list')
    printf '%s\n' '{"sessions":[{"session_id":"session:test","label":"Test"}]}' ;;
  '--server=malformed session.list') printf '%s\n' '{"sessions":[]} trailing' ;;
  '--server=failed session.list') exit 3 ;;
  'session.view -')
    jq --exit-status '. == {session_id:"session:test"}' >/dev/null
    printf '%s\n' '{"revision":7}' ;;
  'session.new_window -')
    jq --exit-status '. == {session_id:"session:test", window_label:"Logs", focus:false,
      layout:{block:{flavor:"com.superlogical.terminal.shell",options:{cwd:"/tmp/a b"}}}}' >/dev/null
    printf '%s\n' '{"window_id":"window:test","block_ids":["block:test"]}' ;;
  'com.superlogical.terminal.format -')
    jq --exit-status '. == {session_id:"session:test", block_id:"block:test",
      args:{format:"text",max_bytes:128,trim:true}}' >/dev/null
    printf '%s\n' '{"content":"hello","id":1}' ;;
  'com.superlogical.terminal.write -')
    jq --exit-status '. == {session_id:"session:test", block_id:"block:test", args:{data:"ping\n"}}' >/dev/null
    printf '%s\n' '{"bytes_written":5}' ;;
  'session.close_window -')
    jq --exit-status '. == {session_id:"session:test", window_id:"window:test"}' >/dev/null
    printf '%s\n' '{"revision":9}' ;;
  *) exit 2 ;;
esac
