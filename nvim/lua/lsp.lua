-- Native Neovim 0.11–0.13 LSP configuration (`vim.lsp.config` / `vim.lsp.enable` / `vim.lsp.completion`).

vim.diagnostic.config({
  severity_sort = true,
  virtual_text = {
    prefix = "",
    spacing = 2,
    format = function(diagnostic)
      local source = diagnostic.source and (diagnostic.source .. " ") or ""
      local code = diagnostic.code and ("[" .. diagnostic.code .. "] ") or ""
      return string.format("%s%s%s", source, code, diagnostic.message)
    end,
  },
})

vim.api.nvim_create_autocmd("LspAttach", {
  group = vim.api.nvim_create_augroup("user-lsp-attach", { clear = true }),
  callback = function(args)
    local client = vim.lsp.get_client_by_id(args.data.client_id)
    if not client then
      return
    end

    -- Built-in LSP auto-completion (replaces blink.cmp)
    if client:supports_method(vim.lsp.protocol.Methods.textDocument_completion) then
      vim.lsp.completion.enable(true, client.id, args.buf, { autotrigger = true })
    end

    -- Standard Vim `gd` / `gD` enhanced with fzf-lua when available
    if client:supports_method(vim.lsp.protocol.Methods.textDocument_definition) then
      vim.keymap.set("n", "gd", function()
        local ok, fzf = pcall(require, "fzf-lua")
        if ok then
          fzf.lsp_definitions({ jump1 = true })
        else
          vim.lsp.buf.definition()
        end
      end, { buffer = args.buf, desc = "Go to definition" })

      vim.keymap.set("n", "gD", function()
        local ok, fzf = pcall(require, "fzf-lua")
        if ok then
          fzf.lsp_definitions({ jump1 = false })
        else
          vim.lsp.buf.declaration()
        end
      end, { buffer = args.buf, desc = "Peek definition" })
    end
  end,
})

-- Auto-enable every server defined in `lsp/*.lua` on first file open
vim.api.nvim_create_autocmd({ "BufReadPre", "BufNewFile" }, {
  group = vim.api.nvim_create_augroup("user-lsp-enable", { clear = true }),
  once = true,
  callback = function()
    local servers = vim
      .iter(vim.api.nvim_get_runtime_file("lsp/*.lua", true))
      :map(function(file)
        return vim.fn.fnamemodify(file, ":t:r")
      end)
      :totable()
    vim.lsp.enable(servers)
  end,
})
