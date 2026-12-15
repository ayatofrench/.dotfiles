export def --env --wrapped opam-env [...args: string] {
  if (which opam | is-empty) {
    return
  }

  let output = (^opam env --shell=powershell ...$args | complete)
  if $output.exit_code != 0 {
    if ($output.stderr | is-not-empty) {
      print --stderr $output.stderr
    }
    return
  }

  let rows = (
    $output.stdout
    | lines
    | parse "$env:{key} = '{val}'"
  )

  for row in $rows {
    let val = ($row.val | str replace --all "''" "'")
    if ($val | is-empty) {
      hide-env --ignore-errors $row.key
    } else if $row.key == "PATH" {
      $env.PATH = ($val | split row (char esep))
    } else {
      load-env {($row.key): $val}
    }
  }
}

export-env {
  let opam_root = ($env.OPAMROOT? | default ($env.HOME | path join ".opam"))
  if (which opam | is-not-empty) and ($opam_root | path exists) {
    opam-env
  }
}
