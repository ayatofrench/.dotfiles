-- Highlight, edit, and navigate code using Neovim's built-in treesitter +
-- the rewritten `main` branch of nvim-treesitter (parser/queries installer).
--
-- NOTE: the legacy `master` branch of nvim-treesitter is archived and
-- incompatible with Neovim 0.12+. On 0.12 the query directive `match` table
-- changed from `TSNode` to `TSNode[]`, and master's `query_predicates.lua`
-- crashes the highlighter with "attempt to call method 'range' (a nil value)",
-- which breaks file opens / fzf previews. The `main` branch drops those
-- modules and relies on Neovim's built-in `vim.treesitter.start()` instead.
return {
  {
    'nvim-treesitter/nvim-treesitter',
    branch = 'main',
    lazy = false, -- plugin does not support lazy loading
    build = ':TSUpdate',
    opts = {
      install_dir = vim.fn.stdpath('data') .. '/site',
    },
    config = function(_, opts)
      local ts = require('nvim-treesitter')
      ts.setup(opts)

      -- Languages we want available. Only the ones not yet installed are
      -- fetched; this avoids hitting the network on every startup.
      local wanted = {
        'astro',
        'bash',
        'c',
        'comment',
        'dockerfile',
        'elixir',
        'fish',
        'gitcommit',
        'go',
        'graphql',
        'html',
        'java',
        'javascript',
        'json',
        'json5',
        'lua',
        'markdown',
        'markdown_inline',
        'nu',
        'ocaml',
        'odin',
        'python',
        'query',
        'regex',
        'rust',
        'scss',
        'sql',
        'svelte',
        'toml',
        'tsx',
        'typescript',
        'vim',
        'vimdoc',
        'yaml',
        'zig',
      }
      local installed = {}
      for _, lang in ipairs(ts.get_installed()) do
        installed[lang] = true
      end
      local missing = {}
      for _, lang in ipairs(wanted) do
        if not installed[lang] then
          missing[#missing + 1] = lang
        end
      end
      if #missing > 0 then
        ts.install(missing)
      end

      local group = vim.api.nvim_create_augroup('treesitter', { clear = true })

      -- Highlighting + (experimental) indent via Neovim's built-in treesitter.
      -- Treesitter unindents YAML lists, so keep indent off for yaml.
      vim.api.nvim_create_autocmd('FileType', {
        group = group,
        callback = function(args)
          local ok = pcall(vim.treesitter.start, args.buf)
          if not ok then
            return
          end
          if vim.bo[args.buf].filetype ~= 'yaml' then
            vim.bo[args.buf].indentexpr = "v:lua.require'nvim-treesitter'.indentexpr()"
          end
        end,
      })

      -- Incremental selection (replaces the module removed from `main`).
      -- <cr> grows to the parent node, <bs> shrinks to the first child.
      local function current_node()
        return vim.treesitter.get_node(0)
      end

      local function select_node(node)
        local sr, sc, er, ec = node:range()
        -- Visual select the node range (rows are 0-indexed, cols inclusive-ish).
        vim.api.nvim_win_set_cursor(0, { sr + 1, sc })
        if vim.fn.mode() ~= 'v' then
          vim.cmd('normal! v')
        end
        vim.api.nvim_win_set_cursor(0, { er + 1, math.max(0, ec - 1) })
      end

      local function node_incremental()
        local node = current_node()
        if not node then
          return
        end
        local parent = node:parent()
        if parent then
          select_node(parent)
        end
      end

      local function node_decremental()
        local node = current_node()
        if not node then
          return
        end
        local child = node:named_child(0)
        if child then
          select_node(child)
        end
      end

      vim.api.nvim_create_autocmd('FileType', {
        group = group,
        callback = function(args)
          if not pcall(vim.treesitter.get_parser, args.buf) then
            return
          end
          vim.keymap.set('n', '<cr>', node_incremental, { buffer = args.buf, desc = 'Increment selection' })
          vim.keymap.set('n', '<bs>', node_decremental, { buffer = args.buf, desc = 'Decrement selection' })
        end,
      })
    end,
  },
}
