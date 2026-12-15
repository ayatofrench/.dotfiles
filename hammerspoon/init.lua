---@type table
_G.hs = _G.hs

PaperWM = hs.loadSpoon("PaperWM")

local space_watcher = nil

do -- HOTKEYS
  local super = { "cmd", "ctrl" }
  local super_alt = { "cmd", "ctrl", "alt" }
  local super_shift = { "cmd", "ctrl", "shift" }

  local actions = PaperWM.actions.actions()

  -- SPACES
  for index = 1, 5 do
    hs.hotkey.bind({ "alt", "shift" }, tostring(index), actions["move_window_" .. index])
  end

  -- FOCUS
  PaperWM.drag_window = super
  hs.hotkey.bind(super, "left", function()
    actions.focus_left()
    actions.center_window()
  end)
  hs.hotkey.bind(super, "down", actions.focus_down)
  hs.hotkey.bind(super, "up", actions.focus_up)
  hs.hotkey.bind(super, "right", function()
    actions.focus_right()
    actions.center_window()
  end)

  -- RESIZE
  do
    local windowResize = function(offsetWidth, offsetHeight)
      local window = hs.window.focusedWindow()
      if not window then return end

      local frame = window:frame()
      local screen_frame = window:screen():frame()

      frame.w = math.max(100, math.min(frame.w + offsetWidth, screen_frame.x2 - frame.x))
      frame.h = math.max(100, math.min(frame.h + offsetHeight, screen_frame.y2 - frame.y))

      window:setFrame(frame)
    end

    local columnRightBorderMove = function(offset)
      local window = hs.window.focusedWindow()
      if not window then return end

      local index = PaperWM.state.windowIndex(window)
      if not index then
        windowResize(offset, 0)
        return
      end

      local canvas = PaperWM.windows.getCanvas(window:screen())

      local frame = window:frame()
      frame.w = math.max(100, math.min(frame.w + offset, canvas.w))

      PaperWM.windows.moveWindow(window, frame)
      PaperWM:tileSpace(index.space, window)
    end

    local dividerMove = function(offset)
      local window = hs.window.focusedWindow()
      if not window then return end

      local index = PaperWM.state.windowIndex(window)
      if not index then
        windowResize(0, offset)
        return
      end

      local column = PaperWM.state.windowList(index.space, index.col)
      if not column or #column == 1 then return end

      local above = index.row < #column and window or column[index.row - 1]

      local canvas = PaperWM.windows.getCanvas(window:screen())

      local frame = above:frame()
      frame.h = math.max(100, math.min(frame.h + offset, canvas.y2 - 100 - frame.y))

      PaperWM.windows.moveWindow(above, frame)
      PaperWM:tileSpace(index.space, above)
    end

    hs.hotkey.bind(super_alt, "left", function() columnRightBorderMove(-100) end)
    hs.hotkey.bind(super_alt, "down", function() dividerMove(100) end)
    hs.hotkey.bind(super_alt, "up", function() dividerMove(-100) end)
    hs.hotkey.bind(super_alt, "right", function() columnRightBorderMove(100) end)
  end

  hs.hotkey.bind(super_alt, "f", actions.full_width)

  -- SWAP / MOVE
  do
    PaperWM.lift_window = super_shift

    local swapOrMove = function(swap, offsetX, offsetY)
      return function()
        local window = hs.window.focusedWindow()
        if not window then return end

        if PaperWM.state.windowIndex(window) then
          swap()
          return
        end

        local frame = window:frame()
        window:setTopLeft({ x = frame.x + offsetX, y = frame.y + offsetY })
      end
    end

    hs.hotkey.bind(super_shift, "left", swapOrMove(actions.swap_left, -100, 0))
    hs.hotkey.bind(super_shift, "down", swapOrMove(actions.swap_down, 0, 100))
    hs.hotkey.bind(super_shift, "up", swapOrMove(actions.swap_up, 0, -100))
    hs.hotkey.bind(super_shift, "right", swapOrMove(actions.swap_right, 100, 0))
  end

  -- SLURP & BARF
  hs.hotkey.bind(super_shift, "t", actions.slurp_in)
  hs.hotkey.bind(super_shift, "g", actions.barf_out)

  -- MISC
  hs.hotkey.bind(super, "q", function()
    local window = hs.window.focusedWindow()
    if not window then return end
    window:close()
  end)
  hs.hotkey.bind(super, "c", actions.center_window)
  hs.hotkey.bind(super, "f", actions.toggle_floating)

  -- APPLICATIONS
  hs.hotkey.bind({ "cmd" }, "return", function()
    hs.execute("open -n -a Ghostty")
  end)

  PaperWM.swipe_fingers = 3
  PaperWM.swipe_gain = 1.7

  -- FALL BACK TO SYSTEM WINDOW GRAB ON FLOATING
  do
    local mouseHandler = PaperWM.events.mouseHandler

    PaperWM.events.mouseHandler = function(wm)
      local handler = mouseHandler(wm)

      return function(event)
        local drag_click = event:getType() == hs.eventtap.event.types.leftMouseDown
          and (event:getFlags():containExactly(super) or event:getFlags():containExactly(super_shift))
        if not drag_click then return handler(event) end

        local cursor = hs.geometry.new(event:location())
        for _, window in ipairs(hs.window.orderedWindows()) do
          if cursor:inside(window:frame()) then
            if not wm.state.windowIndex(window) then return false end
            break
          end
        end

        return handler(event)
      end
    end
  end

  -- FLOATING WINDOWS ON TOP
  PaperWM.window_filter:subscribe({
    hs.window.filter.windowFocused,
    hs.window.filter.windowVisible,
  }, function(window)
    if not PaperWM.state.windowIndex(window) then return end

    for id in pairs(PaperWM.state.is_floating) do
      local floating = hs.window.get(id)
      if floating then floating:raise() end
    end
  end)

  PaperWM:start()
end

do -- SPACE BUTTONS
  local space_buttons = {}

  local updateSpaceButtons = function()
    local current_space = hs.spaces.activeSpaceOnScreen()
    local spaces = hs.spaces.allSpaces()[hs.screen.mainScreen():getUUID()]
    if not spaces then return end

    if #space_buttons ~= #spaces then
      for _, button in pairs(space_buttons) do
        button:delete()
      end
      space_buttons = {}

      for index = #spaces, 1, -1 do
        space_buttons[index] = hs.menubar.new()
      end
    end

    for index, space in ipairs(spaces) do
      local attributes = space == current_space and {
        color = { red = 1 },
      } or {}

      space_buttons[index]:setTitle(hs.styledtext.new(tostring(index), attributes))
    end
  end

  space_watcher = hs.spaces.watcher.new(updateSpaceButtons)
  space_watcher:start()

  updateSpaceButtons()
end

do -- NO ANIMATIONS
  hs.window.animationDuration = 0
end
