return {
	{
		"stevearc/conform.nvim",
		opts = {
			formatters_by_ft = {
				astro = { "biome" },
				lua = { "stylua" },
				typescript = { "oxfmt" },
				typescriptreact = { "oxfmt" },
				python = { "ruff_format" },
				c = { "clang-format" },
				rust = { "rustfmt" },
			},
			format_after_save = {
				timeout_ms = 500,
				lsp_format = "never",
				async = true,
			},
		},
	},
}
