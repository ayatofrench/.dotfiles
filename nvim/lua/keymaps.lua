-- Doom Emacs <Space> chord map.
-- Basic Vim motions, text objects, operators, and Ex commands stay standard.

local map = vim.keymap.set

local function fzf(fn, opts)
  return function()
    require("fzf-lua")[fn](opts)
  end
end

local function fff(fn, opts)
  return function()
    require("fff")[fn](opts)
  end
end

local function open_mini_files(use_cwd)
  return function()
    local mf = require("mini.files")
    if use_cwd then
      mf.open(vim.uv.cwd(), false)
      return
    end
    local bufname = vim.api.nvim_buf_get_name(0)
    local path = vim.fn.fnamemodify(bufname, ":p")
    if path ~= "" and vim.uv.fs_stat(path) then
      mf.open(bufname, false)
    else
      mf.open(vim.uv.cwd(), false)
    end
  end
end

local function open_bottom_terminal()
  vim.cmd.new()
  vim.cmd.wincmd("J")
  vim.api.nvim_win_resize(0, nil, 12)
  vim.wo.winfixheight = true
  vim.cmd.term()
  vim.cmd.startinsert()
end

-- TOP-LEVEL DOOM CHORDS
map("n", "<leader><leader>", fff("find_files"), { desc = "Find file in project" })
map("n", "<leader>.", open_mini_files(false), { desc = "Browse current directory" })
map("n", "<leader>,", fzf("buffers"), { desc = "Switch buffer" })
map("n", "<leader>/", fff("live_grep"), { desc = "Search project" })
map("n", "<leader>*", function()
  require("fff").live_grep({ query = vim.fn.expand("<cword>") })
end, { desc = "Search word in project" })
map("n", "<leader>:", fzf("commands"), { desc = "Command palette (M-x)" })
map("n", "<leader>;", fzf("command_history"), { desc = "Command history" })
map("n", "<leader>`", "<cmd>b#<cr>", { desc = "Switch to last buffer" })
map("n", "<leader>'", fzf("resume"), { desc = "Resume last search" })
map("n", "<leader>u", "<cmd>Undotree<cr>", { desc = "Undo tree" })

-- FILE (<leader>f)
map("n", "<leader>ff", fff("find_files"), { desc = "Find file" })
map("n", "<leader>fr", fzf("oldfiles"), { desc = "Recent files" })
map("n", "<leader>fs", "<cmd>update<cr>", { desc = "Save file" })
map("n", "<leader>fS", "<cmd>wall<cr>", { desc = "Save all files" })
map("n", "<leader>fR", open_mini_files(false), { desc = "Rename / browse file" })
map("n", "<leader>fp", function()
  require("fff").find_files_in_dir(vim.fn.stdpath("config"))
end, { desc = "Find file in config" })
map("n", "<leader>fy", function()
  local path = vim.fn.expand("%:.")
  vim.fn.setreg("+", path)
  vim.notify("Yanked: " .. path)
end, { desc = "Yank relative path" })
map("n", "<leader>fY", function()
  local path = vim.fn.expand("%:p")
  vim.fn.setreg("+", path)
  vim.notify("Yanked: " .. path)
end, { desc = "Yank full path" })

-- BUFFER (<leader>b)
map("n", "<leader>bb", fzf("buffers"), { desc = "Switch buffer" })
map("n", "<leader>bd", "<cmd>bdelete<cr>", { desc = "Kill buffer" })
map("n", "<leader>bk", "<cmd>bdelete<cr>", { desc = "Kill buffer" })
map("n", "<leader>bK", function()
  local current = vim.api.nvim_get_current_buf()
  for _, buf in ipairs(vim.api.nvim_list_bufs()) do
    if buf ~= current and vim.bo[buf].buflisted then
      pcall(vim.api.nvim_buf_delete, buf, {})
    end
  end
end, { desc = "Kill other buffers" })
map("n", "<leader>bn", "<cmd>bnext<cr>", { desc = "Next buffer" })
map("n", "<leader>bp", "<cmd>bprevious<cr>", { desc = "Previous buffer" })
map("n", "<leader>bs", "<cmd>update<cr>", { desc = "Save buffer" })
map("n", "<leader>bS", "<cmd>wall<cr>", { desc = "Save all buffers" })
map("n", "<leader>br", "<cmd>edit!<cr>", { desc = "Revert buffer" })
map("n", "<leader>bx", function()
  vim.cmd.enew()
  vim.bo.buftype = "nofile"
  vim.bo.bufhidden = "hide"
  vim.bo.swapfile = false
end, { desc = "Scratch buffer" })

-- WINDOW (<leader>w)
map("n", "<leader>wh", "<C-w>h", { desc = "Window left" })
map("n", "<leader>wj", "<C-w>j", { desc = "Window down" })
map("n", "<leader>wk", "<C-w>k", { desc = "Window up" })
map("n", "<leader>wl", "<C-w>l", { desc = "Window right" })
map("n", "<leader>wH", "<C-w>H", { desc = "Move window far left" })
map("n", "<leader>wJ", "<C-w>J", { desc = "Move window far down" })
map("n", "<leader>wK", "<C-w>K", { desc = "Move window far up" })
map("n", "<leader>wL", "<C-w>L", { desc = "Move window far right" })
map("n", "<leader>ws", "<C-w>s", { desc = "Split horizontal" })
map("n", "<leader>wv", "<C-w>v", { desc = "Split vertical" })
map("n", "<leader>wd", "<C-w>q", { desc = "Close window" })
map("n", "<leader>wq", "<C-w>q", { desc = "Close window" })
map("n", "<leader>wo", "<C-w>o", { desc = "Close other windows" })
map("n", "<leader>ww", "<C-w>w", { desc = "Other window" })
map("n", "<leader>w=", "<C-w>=", { desc = "Balance windows" })
map("n", "<leader>wm", "<C-w>_<C-w>|", { desc = "Maximize window" })

-- PROJECT (<leader>p)
map("n", "<leader>pf", fff("find_files"), { desc = "Find file in project" })
map("n", "<leader>pb", fzf("buffers"), { desc = "Project buffers" })
map("n", "<leader>pt", fzf("grep", { search = "TODO|FIXME|HACK|NOTE", no_esc = true }), { desc = "Find TODOs" })
map("n", "<leader>pc", ":make ", { desc = "Compile (:make)" })

-- SEARCH (<leader>s)
map("n", "<leader>ss", fzf("lgrep_curbuf"), { desc = "Search buffer" })
map("n", "<leader>sS", fzf("grep_curbuf"), { desc = "Search word in buffer" })
map("n", "<leader>sp", fff("live_grep"), { desc = "Search project" })
map("n", "<leader>sP", function()
  require("fff").live_grep({ query = vim.fn.expand("<cword>") })
end, { desc = "Search word in project" })
map("n", "<leader>si", fzf("lsp_document_symbols"), { desc = "Document symbols (imenu)" })
map("n", "<leader>sI", fzf("lsp_workspace_symbols"), { desc = "Workspace symbols" })
map("n", "<leader>sj", fzf("jumps"), { desc = "Jump list" })
map("n", "<leader>sm", fzf("marks"), { desc = "Marks" })
map("n", "<leader>sr", fzf("registers"), { desc = "Registers" })
map("n", "<leader>sk", fzf("keymaps"), { desc = "Keymaps" })

-- CODE / LSP (<leader>c)
map({ "n", "v" }, "<leader>ca", vim.lsp.buf.code_action, { desc = "Code action" })
map("n", "<leader>cd", fzf("lsp_definitions", { jump1 = true }), { desc = "Jump to definition" })
map("n", "<leader>cD", fzf("lsp_references"), { desc = "Jump to references" })
map("n", "<leader>ci", fzf("lsp_implementations"), { desc = "Jump to implementations" })
map("n", "<leader>ct", fzf("lsp_typedefs"), { desc = "Jump to type definition" })
map("n", "<leader>cr", vim.lsp.buf.rename, { desc = "Rename symbol" })
map("n", "<leader>ck", vim.lsp.buf.hover, { desc = "Documentation" })
map("n", "<leader>ce", vim.diagnostic.open_float, { desc = "Line diagnostics" })
map("n", "<leader>cx", fzf("diagnostics_document"), { desc = "Buffer diagnostics" })
map("n", "<leader>cX", fzf("diagnostics_workspace"), { desc = "Workspace diagnostics" })
map({ "n", "v" }, "<leader>cf", function()
  local ok, conform = pcall(require, "conform")
  if ok then
    conform.format({ async = true, lsp_format = "fallback" })
  else
    vim.lsp.buf.format({ async = true })
  end
end, { desc = "Format buffer" })

-- GIT (<leader>g)
map("n", "<leader>gg", fzf("git_status"), { desc = "Git status" })
map("n", "<leader>gb", fzf("git_branches"), { desc = "Git branches" })
map("n", "<leader>gl", fzf("git_commits"), { desc = "Git commits" })
map("n", "<leader>gL", fzf("git_bcommits"), { desc = "Git buffer commits" })
map("n", "<leader>gB", function() require("gitsigns").blame_line({ full = true }) end, { desc = "Git blame line" })
map("n", "<leader>gd", function() require("gitsigns").diffthis() end, { desc = "Git diff file" })
map("n", "<leader>gp", function() require("gitsigns").preview_hunk() end, { desc = "Preview hunk" })
map("n", "<leader>gs", function() require("gitsigns").stage_hunk() end, { desc = "Stage hunk" })
map("n", "<leader>gr", function() require("gitsigns").reset_hunk() end, { desc = "Reset hunk" })
map("n", "<leader>g]", function() require("gitsigns").nav_hunk("next") end, { desc = "Next hunk" })
map("n", "<leader>g[", function() require("gitsigns").nav_hunk("prev") end, { desc = "Prev hunk" })

-- OPEN (<leader>o)
map("n", "<leader>op", open_mini_files(true), { desc = "File tree (project)" })
map("n", "<leader>ot", open_bottom_terminal, { desc = "Terminal popup" })
map("n", "<leader>oT", "<cmd>terminal<cr>", { desc = "Terminal here" })
map("n", "<leader>ou", "<cmd>Undotree<cr>", { desc = "Undo tree" })

-- TOGGLE (<leader>t)
map("n", "<leader>tl", function()
  vim.wo.number = not vim.wo.number
  vim.wo.relativenumber = vim.wo.number
end, { desc = "Line numbers" })
map("n", "<leader>tw", "<cmd>setlocal wrap!<cr>", { desc = "Word wrap" })
map("n", "<leader>ts", "<cmd>setlocal spell!<cr>", { desc = "Spell check" })
map("n", "<leader>ti", function()
  vim.lsp.inlay_hint.enable(not vim.lsp.inlay_hint.is_enabled({ bufnr = 0 }), { bufnr = 0 })
end, { desc = "LSP inlay hints" })
map("n", "<leader>td", function()
  vim.diagnostic.enable(not vim.diagnostic.is_enabled({ bufnr = 0 }), { bufnr = 0 })
end, { desc = "Diagnostics" })
map("n", "<leader>tb", function()
  require("gitsigns").toggle_current_line_blame()
end, { desc = "Git blame virtual text" })

-- HELP (<leader>h)
map("n", "<leader>hh", fzf("helptags"), { desc = "Help tags" })
map("n", "<leader>hk", fzf("keymaps"), { desc = "Describe keymaps" })
map("n", "<leader>hc", "<cmd>checkhealth<cr>", { desc = "Checkhealth" })
map("n", "<leader>hp", "<cmd>checkhealth vim.pack<cr>", { desc = "Plugins (vim.pack)" })
map("n", "<leader>hP", "<cmd>packupdate<cr>", { desc = "Update plugins" })

-- QUIT / SESSION (<leader>q)
map("n", "<leader>qq", "<cmd>qa<cr>", { desc = "Quit" })
map("n", "<leader>qQ", "<cmd>qa!<cr>", { desc = "Quit without saving" })
map("n", "<leader>qs", "<cmd>wqa<cr>", { desc = "Save and quit" })
map("n", "<leader>qr", "<cmd>restart<cr>", { desc = "Restart Neovim" })
