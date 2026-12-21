local opt = vim.opt

-- Leaders (Doom Emacs uses Space as leader)
vim.g.mapleader = " "
vim.g.maplocalleader = " "

-- UI & Display
opt.termguicolors = true
opt.number = true
opt.relativenumber = true
opt.signcolumn = "yes"
opt.colorcolumn = "100"
opt.scrolloff = 8
opt.sidescrolloff = 8
opt.wrap = true
opt.linebreak = true
opt.guicursor = ""
opt.conceallevel = 2
opt.winborder = "rounded"
opt.pumborder = "rounded"
opt.pummaxwidth = 50
opt.splitright = true
opt.splitbelow = true
opt.confirm = true

-- Editing & Indentation
opt.tabstop = 2
opt.softtabstop = 2
opt.shiftwidth = 2
opt.expandtab = true
opt.smartindent = true
opt.formatoptions:remove("o")
opt.isfname:append("@-@")
opt.clipboard = "unnamedplus"

-- Search
opt.ignorecase = true
opt.smartcase = true
opt.hlsearch = true -- auto-cleared on cursor move by built-in `nohlsearch` pack
opt.incsearch = true
opt.inccommand = "split"

-- Built-in Completion (Neovim 0.12/0.13)
opt.completeopt = { "fuzzy", "menuone", "noinsert", "popup", "nearest" }

-- Persistence & Timings
opt.swapfile = false
opt.backup = false
opt.undofile = true
opt.updatetime = 200
opt.timeoutlen = 300
opt.errorbells = false

-- Disable legacy netrw (using mini.files instead)
vim.g.loaded_netrw = 1
vim.g.loaded_netrwPlugin = 1
