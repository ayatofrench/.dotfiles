$env.ENV_CONVERSIONS.PATH = {
  from_string: {|string|
    $string | split row (char esep) | path expand --no-symlink
  }
  to_string: {|value|
    $value | path expand --no-symlink | str join (char esep)
  }
}

let state_home = (
  $env.XDG_STATE_HOME?
  | default ($env.HOME | path join '.local' 'state')
)

let hjem_bin = (
  $state_home
  | path join 'hjem' 'standalone' 'current-profile' 'bin'
)

if ($hjem_bin | path exists) {
  $env.PATH = $env.PATH | prepend $hjem_bin
}

# Homebrew setup
if ('/opt/homebrew' | path type) == 'dir' {
  $env.HOMEBREW_PREFIX = '/opt/homebrew'
  $env.HOMEBREW_CELLAR = '/opt/homebrew/Cellar'
  $env.HOMEBREW_REPOSITORY = '/opt/homebrew'
  $env.PATH = $env.PATH? | prepend [
    '/opt/homebrew/bin'
    '/opt/homebrew/sbin'
    '/opt/homebrew/opt/postgresql@16/bin'
  ]
  $env.MANPATH = $env.MANPATH? | prepend '/opt/homebrew/share/man'
  $env.INFOPATH = $env.INFOPATH? | prepend '/opt/homebrew/share/info'
  $env.LLVM_CONFIG = '/opt/homebrew/opt/llvm@20/bin/llvm-config'
}

if ($'($env.HOME)/.cargo' | path type) == 'dir' {
  $env.PATH = $env.PATH? | append [
    $'($env.HOME)/.cargo/bin'
  ]
}

if ($'($env.HOME)/tools/Odin' | path type) == 'dir' {
  $env.PATH = $env.PATH? | append [
    $'($env.HOME)/tools/Odin'
  ]
}

if ($'($env.HOME)/.local/bin' | path type) == 'dir' {
  $env.PATH = $env.PATH? | append [
    $'($env.HOME)/.local/bin'
  ]
}

if ($'($env.HOME)/.amp/bin' | path type) == 'dir' {
  $env.PATH = $env.PATH? | append [
    $'($env.HOME)/.amp/bin'
  ]
}

if ($'($env.HOME)/.bun/bin' | path type) == 'dir' {
  $env.PATH = $env.PATH? | append [
    $'($env.HOME)/.bun/bin'
  ]
}

if ($'($env.HOME)/Library/pnpm/.tools/pnpm-exe/10.18.2/pnpm' | path type) == 'dir' {
  $env.PNPM_HOME = $'($env.HOME)/Library/pnpm/.tools/pnpm-exe/10.18.2/pnpm'
}

if (sys host | get name | $in == "Darwin") {
  $env.SSH_AUTH_SOCK = $'($env.HOME)/.bitwarden-ssh-agent.sock'
}

# let shims_dir = (
#   if ( $env | get --ignore-errors ASDF_DATA_DIR | is-empty ) {
#     $env.HOME | path join '.asdf'
#   } else {
#     $env.ASDF_DATA_DIR
#   } | path join 'shims'
# )
# $env.PATH = ( $env.PATH | split row (char esep) | where { |p| $p != $shims_dir } | prepend $shims_dir )
