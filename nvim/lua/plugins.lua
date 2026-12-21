-- Minimal plugin set managed by Neovim 0.13's built-in `vim.pack`.
-- Every plugin here also exists in `nixpkgs#vimPlugins` for an easy future port to pure Nix.
-- Manage with `:packupdate`, `:packdel`, and `:checkhealth vim.pack`.

local gh = function(repo)
  return "https://github.com/" .. repo
end

-- Build/update hooks must be registered before `vim.pack.add()`.
vim.api.nvim_create_autocmd("PackChanged", {
  group = vim.api.nvim_create_augroup("user-pack-hooks", { clear = true }),
  callback = function(ev)
    local name, kind = ev.data.spec.name, ev.data.kind
    if name == "fff.nvim" and (kind == "install" or kind == "update") then
      if not ev.data.active then
        vim.cmd.packadd("fff.nvim")
      end
      require("fff.download").download_or_build_binary()
    end
  end,
})

-- Treesitter grammars & queries are provided by Nix (`modules/neovim.mod.nix`).
vim.pack.add({
  gh("sainnhe/gruvbox-material"),
  gh("nvim-tree/nvim-web-devicons"),
  gh("folke/which-key.nvim"),
  gh("dmtrKovalenko/fff.nvim"),
  gh("ibhagwan/fzf-lua"),
  gh("echasnovski/mini.files"),
  gh("lewis6991/gitsigns.nvim"),
  gh("stevearc/conform.nvim"),
}, { confirm = false })

-- Colorscheme (matches Doom `doom-gruvbox` & Helix `gruvbox_dark_hard`)
vim.g.gruvbox_material_enable_italic = true
vim.g.gruvbox_material_background = "hard"
vim.g.gruvbox_material_foreground = "original"
vim.g.gruvbox_material_ui_contrast = "high"
pcall(vim.cmd.colorscheme, "gruvbox-material")

-- which-key (Doom Emacs chord discovery popup)
local ok_wk, wk = pcall(require, "which-key")
if ok_wk then
  wk.setup({
    preset = "helix",
    delay = 250,
    spec = {
      { "<leader>b", group = "buffer" },
      { "<leader>c", group = "code" },
      { "<leader>f", group = "file" },
      { "<leader>g", group = "git" },
      { "<leader>h", group = "help" },
      { "<leader>o", group = "open" },
      { "<leader>p", group = "project" },
      { "<leader>q", group = "quit/session" },
      { "<leader>s", group = "search" },
      { "<leader>t", group = "toggle" },
      { "<leader>w", group = "window" },
    },
  })
end

-- fff.nvim (Rust-backed file picker & live grep)
local ok_fff, fff = pcall(require, "fff")
if ok_fff then
  fff.setup({})
end

-- fzf-lua (buffers, LSP, git, help, commands, ui_select)
local ok_fzf, fzf = pcall(require, "fzf-lua")
if ok_fzf then
  fzf.setup({ "default-title" })
  fzf.register_ui_select()
end

-- mini.files
local ok_mf, mini_files = pcall(require, "mini.files")
if ok_mf then
  mini_files.setup({
    mappings = {
      show_help = "?",
      go_in_plus = "<CR>",
    },
    windows = {
      width_nofocus = 25,
    },
    options = {
      permanent_delete = false,
    },
  })
end

-- gitsigns
local ok_gs, gitsigns = pcall(require, "gitsigns")
if ok_gs then
  gitsigns.setup({})
end

-- conform (async format-on-save)
local ok_cf, conform = pcall(require, "conform")
if ok_cf then
  conform.setup({
    formatters_by_ft = {
      astro = { "biome" },
      c = { "clang-format" },
      lua = { "stylua" },
      nix = { "nixfmt" },
      python = { "ruff_format" },
      rust = { "rustfmt" },
      typescript = { "oxfmt" },
      typescriptreact = { "oxfmt" },
    },
    format_after_save = {
      timeout_ms = 500,
      lsp_format = "fallback",
      async = true,
    },
  })
end

