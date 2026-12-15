rex.action({
  name = "sessionizer",
  title = "Open Directory Sessionizer",
  category = "Session",
  run = function(ctx)
    if not ctx.session_id then
      error("Open a session before launching the directory picker.", 0)
    end

    local layer, err = rex.session.new_layer({
      bounds = { 0.03, 0.04, 0.94, 0.92 },
      focus = true,
      layout = rex.layout.block({
        flavor = "com.superlogical.terminal.shell",
        options = {
          shell = "/bin/zsh",
          command = {
            "/bin/zsh",
            "-lic",
            [[export FZF_DEFAULT_OPTS="${FZF_DEFAULT_OPTS:-} --height=100% --layout=reverse --border=rounded --padding=1,2 --margin=0 --no-preview --color=fg:#ffffff,bg:#101018,fg+:#ffffff,bg+:#334466,gutter:#101018,border:#a6adc8,hl:#ffcc66,hl+:#ffdd88,prompt:#89dceb,pointer:#ffcc66"; exec "$HOME/.nix-profile/bin/nu" --commands 'source ~/.config/nushell/rex-sessionizer.nu; rex-sessionizer']],
          },
          exit = { on_completion = true },
        },
      }),
    })
    if err then
      error(err, 0)
    end
    return { layer_id = layer.layer_id }
  end,
})

rex.bind("ctrl+s>f", function()
  local _, err = rex.invoke("sessionizer")
  if err then
    error(err, 0)
  end
  return true
end)

rex.bind("ctrl+s>ctrl+s", "pane.send_key", { key = "ctrl+s" })
