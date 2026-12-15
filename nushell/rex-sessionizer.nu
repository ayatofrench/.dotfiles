export def rex-sessionizer [] {
  let selected = (
    fd . $'($env.HOME)/personal' $'($env.HOME)/work/va' $'($env.HOME)/work' $'($env.HOME)' --min-depth 1 --max-depth 1 -H --type d
    | lines
    | each {|path| $path | str replace --all $env.HOME '~' }
    | str join (char newline)
    | fzf
    | complete
  )

  if $selected.exit_code != 0 {
    return
  }

  let selected_path = ($selected.stdout | str trim | path expand)
  if ($selected_path | is-empty) {
    return
  }

  let selected_name = ($selected_path | path basename)
  let listed = (rex ls --json | complete)
  if $listed.exit_code != 0 {
    print --stderr $'Could not list Rex sessions: ($listed.stderr | str trim)'
    return
  }

  let sessions = try {
    $listed.stdout | from json | get sessions
  } catch {
    print --stderr 'Rex returned an invalid session list.'
    return
  }

  let matches = ($sessions | where {|session|
    ($session.label | str lowercase) == ($selected_name | str lowercase)
  })

  let session_id = if ($matches | length) > 1 {
    print --stderr $'More than one Rex session is named "($selected_name)".'
    return
  } else if ($matches | length) == 1 {
    $matches | first | get session_id
  } else {
    let created = (rex new $selected_name --cwd $selected_path --json -- /bin/zsh -lic "exec /Users/ayato.french/.nix-profile/bin/nu" | complete)
    if $created.exit_code != 0 {
      print --stderr $'Could not create Rex session: ($created.stderr | str trim)'
      return
    }

    try {
      $created.stdout | from json | get session_id
    } catch {
      print --stderr 'Rex returned an invalid session ID.'
      return
    }
  }

  let args = ({ session_id: $session_id } | to json --raw)
  let selected_session = (rex do session.select --args $args | complete)
  if $selected_session.exit_code != 0 {
    print --stderr $'Could not select Rex session: ($selected_session.stderr | str trim)'
  }
}

$env.config.keybindings = ($env.config.keybindings | append {
  name: rex_sessionizer
  modifier: control
  keycode: char_f
  mode: [ emacs vi_normal vi_insert ]
  event: {
    send: executehostcommand
    cmd: "rex-sessionizer"
  }
})
