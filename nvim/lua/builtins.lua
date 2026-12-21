-- Neovim 0.12/0.13 built-in features and autocommands.

-- Experimental UI2 (modern cmdline, messages, and pager)
local ok_ui2, ui2 = pcall(require, "vim._core.ui2")
if ok_ui2 then
  ui2.enable({})
end

-- Built-in optional packages shipped with Neovim 0.12/0.13
vim.cmd.packadd("nohlsearch")
vim.cmd.packadd("nvim.undotree")
vim.cmd.packadd("nvim.difftool")

local group = vim.api.nvim_create_augroup("user-builtins", { clear = true })

-- Highlight yanked text briefly
vim.api.nvim_create_autocmd("TextYankPost", {
  group = group,
  callback = function()
    vim.hl.on_yank({ timeout = 200 })
  end,
})

-- Built-in Treesitter highlighting & indent (parsers installed via nvim-treesitter)
vim.api.nvim_create_autocmd("FileType", {
  group = group,
  callback = function(args)
    if not pcall(vim.treesitter.start, args.buf) then
      return
    end
    -- Treesitter unindents YAML lists; keep default indent for yaml.
    if vim.bo[args.buf].filetype ~= "yaml" then
      vim.bo[args.buf].indentexpr = "v:lua.require'nvim-treesitter'.indentexpr()"
    end
  end,
})

-- Terminal buffer defaults
vim.api.nvim_create_autocmd("TermOpen", {
  group = group,
  callback = function()
    vim.opt_local.number = false
    vim.opt_local.relativenumber = false
    vim.opt_local.scrolloff = 0
  end,
})

-- Easy escape from terminal mode
vim.keymap.set("t", "<Esc><Esc>", "<C-\\><C-n>", { desc = "Exit terminal mode" })

-- Built-in completion & snippet ergonomic navigation
vim.keymap.set("i", "<C-Space>", function()
  vim.lsp.completion.get()
end, { desc = "Trigger LSP completion" })

vim.keymap.set({ "i", "s" }, "<Tab>", function()
  if vim.fn.pumvisible() == 1 then
    return "<C-n>"
  elseif vim.snippet.active({ direction = 1 }) then
    return "<cmd>lua vim.snippet.jump(1)<cr>"
  else
    return "<Tab>"
  end
end, { expr = true, desc = "Next completion or snippet jump" })

vim.keymap.set({ "i", "s" }, "<S-Tab>", function()
  if vim.fn.pumvisible() == 1 then
    return "<C-p>"
  elseif vim.snippet.active({ direction = -1 }) then
    return "<cmd>lua vim.snippet.jump(-1)<cr>"
  else
    return "<S-Tab>"
  end
end, { expr = true, desc = "Prev completion or snippet jump" })

vim.keymap.set("i", "<CR>", function()
  if vim.fn.pumvisible() == 1 and vim.fn.complete_info({ "selected" }).selected ~= -1 then
    return "<C-y>"
  end
  return "<CR>"
end, { expr = true, desc = "Confirm completion" })
