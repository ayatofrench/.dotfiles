return {
  {
    name = "kiln.nvim",
    dir = "/Users/ayato.french/.t3/scratch/2026-12-15-so-i-have-been-thinking-fecea09e/nvim",
    main = "kiln",
    cmd = {
      "Kiln",
      "KilnOpen",
      "KilnNew",
      "KilnTell",
      "KilnApprove",
      "KilnStatus",
      "KilnModel",
      "KilnSendSelection",
    },
    keys = {
      { "<leader>kk", "<cmd>Kiln<cr>", desc = "Kiln: Toggle cockpit" },
      { "<leader>kn", "<cmd>KilnNew<cr>", desc = "Kiln: New channel" },
      { "<leader>km", "<cmd>KilnModel<cr>", desc = "Kiln: Switch model" },
      { "<leader>ka", "<cmd>KilnApprove<cr>", desc = "Kiln: Approvals" },
      { "<leader>ks", "<cmd>KilnStatus<cr>", desc = "Kiln: Status" },
      { "<leader>kv", ":KilnSendSelection<cr>", mode = "v", desc = "Kiln: Send selection" },
    },
    opts = {
      backend = "autolith",
      preset = "cockpit",
      default_provider = "kiln-opencode",
    },
  },
}
