-- Neovim 0.13+ configuration
-- Basic Vim motions/editing stay standard; <Space> chords follow Doom Emacs.
-- Plugins are managed with built-in `vim.pack` (see lua/plugins.lua).

require("settings")
require("builtins")
require("plugins")
require("lsp")
require("keymaps")
