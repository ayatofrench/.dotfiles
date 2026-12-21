{
  inputs,
  lib,
  self,
  ...
}:
let
  inherit (builtins) removeAttrs;
  inherit (lib.attrsets)
    attrNames
    concatMapAttrs
    filterAttrs
    genAttrs
    getAttr
    hasAttr
    mapAttrsToList
    optionalAttrs
    ;
  inherit (lib.lists)
    filter
    foldr
    singleton
    ;
  inherit (lib.strings)
    hasInfix
    toJSON
    ;
  inherit (lib.trivial)
    const
    flip
    importJSON
    warn
    ;

  # UNSLOP
  extensions.consent-o-matic.id = "mdjildafknihdffpkfmmpnpoiajfjnjd";
  extensions.ublock-origin =
    let
      assets = importJSON "${inputs.ublock}/assets/assets.json";

      filterLists =
        (
          assets
          |> filterAttrs (_: spec: (spec.content or null) == "filters" && (spec.group or null) != "regions")
          |> flip removeAttrs [
            "ublock-experimental"
          ]
          |> attrNames
        )
        ++ [
          "user-filters"

          "https://raw.githubusercontent.com/DandelionSprout/adfilt/refs/heads/master/BrowseWebsitesWithoutLoggingIn.txt"
          "https://raw.githubusercontent.com/DandelionSprout/adfilt/refs/heads/master/ClearURLs%20for%20uBo/clear_urls_uboified.txt"
          "https://raw.githubusercontent.com/DandelionSprout/adfilt/refs/heads/master/LegitimateURLShortener.txt"
          "https://raw.githubusercontent.com/yokoffing/filterlists/refs/heads/main/annoyance_list.txt"
          "https://raw.githubusercontent.com/yokoffing/filterlists/refs/heads/main/click2load.txt"
          "https://raw.githubusercontent.com/yokoffing/filterlists/refs/heads/main/privacy_essentials.txt"
        ];
    in
    {
      id = "blockjmkbacgjkknlgpkjjiijinjdanf";
      preinstalled = true;

      settings.toolbar_pin = "force_pinned";

      policy.userSettings = [
        [
          "suspendUntilListsAreLoaded"
          "true"
        ]
        [
          "userFiltersTrusted"
          "true"
        ]
      ];

      policy.toOverwrite.filterLists =
        filter (name: !(hasInfix "://" name || name == "user-filters" || hasAttr name assets)) filterLists
        |> foldr (name: warn "helium: unknown ublock filter list: ${name}") filterLists;

      policy.toOverwrite.filters =
        # YOUTUBE
        [
          # SHORTS -> WATCH
          ''||youtube.com/shorts/$document,uritransform=/^https:\/\/(?:www\.|m\.)?youtube\.com\/shorts\/([^\/?#]+)/https:\/\/www.youtube.com\/watch?v=\$1/''

          # Allow YouTube embeds without click2load breaking them:
          # https://github.com/uBlockOrigin/uBlock-issues/issues/3868
          "@@||youtube.com/embed/$frame"
          "@@||youtube-nocookie.com/embed/$frame"
        ]
        # OLD REDDIT
        ++ [
          "@@||reddit.com/media$document,uritransform"
          "@@||reddit.com/video/$document,uritransform"
          "@@||reddit.com/mod$document,uritransform"
          "@@||reddit.com/poll$document,uritransform"
          "@@||reddit.com/settings$document,uritransform"
          "@@||reddit.com/topics$document,uritransform"
          "@@||reddit.com/community-points$document,uritransform"
          "@@||reddit.com/appeal$document,uritransform"
          "@@||reddit.com/appeals$document,uritransform"
          "@@||reddit.com/notifications$document,uritransform"
          "@@||reddit.com/message/compose/$document,uritransform"
          "@@||reddit.com/mail^$document,uritransform"
          "@@||reddit.com/answers^$document,uritransform"
          ''@@/^https:\/\/\w*\.?reddit\.com\/r\/[A-Za-z0-9_]+\/s\//$document,uritransform''
          ''@@/^https:\/\/\w*\.?reddit\.com\/.*[?&]new_reddit=true(?:$|[&#])/$document,uritransform''

          ''||reddit.com/gallery/$document,uritransform=/^https:\/\/(?:www\.|np\.|amp\.|i\.)?reddit\.com\/gallery\/(.*)/https:\/\/old.reddit.com\/comments\/\$1/''
          ''||reddit.com^$document,uritransform=/^https:\/\/(?:www\.|np\.|amp\.|i\.)?reddit\.com\/(?!gallery\/)/https:\/\/old.reddit.com\//''

          "old.reddit.com##:is(#eu-cookie-policy, #redesign-beta-optin-btn)"
        ];
    };

  # YOUTUBE
  extensions.dearrow.id = "enamippconapkdmgfgjchkhakpfinmaj";
  extensions.sponsorblock.id = "mnjggcdmjocbbbhaepdhchncahnbgone";

  # VISUALS
  extensions.dark-reader.id = "eimadpbcbfnmbkopoojfekhnkhdbieeh";
  extensions.refined-github.id = "hlepfoohegkhhmjieoechaddaejaokhf";

  # NAVIGATION
  extensions.violentmonkey = {
    id = "jinjaccalgkegednnccohejagnlnfdag";

    preferences.user_scripts_enabled = true;
  };
  extensions.vimium-c.id = "hfjbmagddngcpeloejdejnfgbamkjaeg";

  # SERVICES
  extensions.kagi.id = "cdglnehniifkbagbbombnjghhcihifij";
  extensions.bitwarden = {
    id = "nngceckbapebfimnlniiiahkandclblb";

    settings.toolbar_pin = "force_pinned";
  };

  policy = {
    # EXTENSIONS
    ExtensionInstallBlocklist = singleton "*";

    ExtensionInstallAllowlist = policy.ExtensionInstallForcelist;
    ExtensionInstallForcelist =
      extensions
      |> filterAttrs (_: extension: !(extension.preinstalled or false))
      |> mapAttrsToList (const <| getAttr "id");

    ExtensionInstallSources = singleton "https://services.helium.imput.net/*";

    ExtensionSettings =
      extensions
      |> concatMapAttrs (
        _: extension: optionalAttrs (extension ? settings) { ${extension.id} = extension.settings; }
      );

    "3rdparty".extensions =
      extensions
      |> concatMapAttrs (
        _: extension: optionalAttrs (extension ? policy) { ${extension.id} = extension.policy; }
      );

    # MISC
    DefaultBrowserSettingEnabled = false;

    DeveloperToolsAvailability = 1;

    BatterySaverModeAvailability = 0;

    RestoreOnStartup = 1;

    # BOOKMARKS
    ManagedBookmarks =
      let
        mkFolder = name: children: { inherit name children; };

        mkBookmark = name: url: { inherit name url; };

        mkScriptlet =
          name: javascript:
          mkBookmark name (
            "javascript:"
            + "{${javascript}}"
            + /* javascript */ ''
              void undefined;
            ''
          );
      in
      [
        { toplevel_name = "Tools"; }

        (mkFolder "Archive" [
          (mkFolder "Wayback" [
            (mkScriptlet "View" /* javascript */ ''
              window.open("https://web.archive.org/web/*/" + location.href);
            '')
            (mkScriptlet "Save" /* javascript */ ''
              window.open("https://web.archive.org/save/" + location.href);
            '')
          ])
          (mkFolder "Archive.is" [
            (mkScriptlet "View" /* javascript */ ''
              window.open("https://archive.ph/newest/" + location.href);
            '')
            (mkScriptlet "Save" /* javascript */ ''
              window.open("https://archive.ph/?run=1&url=" + encodeURIComponent(location.href));
            '')
          ])
        ])

        (mkFolder "Reverse Image" (
          let
            mkReverse =
              name: prefix:
              mkScriptlet name /* javascript */ ''
                document.addEventListener("click", function handler(event) {
                  let image = event.target.closest("img");
                  if (!image) return;

                  event.preventDefault();
                  event.stopPropagation();
                  document.removeEventListener("click", handler, true);

                  window.open("${prefix}" + encodeURIComponent(image.src));
                }, true);
              '';
          in
          [
            (mkReverse "Yandex" "https://yandex.com/images/search?rpt=imageview&url=")
            (mkReverse "Google Lens" "https://lens.google.com/uploadbyurl?url=")
            (mkReverse "Bing" "https://www.bing.com/images/search?view=detailv2&iss=sbi&q=imgurl:")
            (mkReverse "TinEye" "https://www.tineye.com/search?url=")
          ]
        ))

        (mkFolder "Nuke" [
          (mkScriptlet "Sticky Elements" /* javascript */ ''
            document.querySelectorAll("body *").forEach((element) => {
              let position = getComputedStyle(element).position;
              if (position === "fixed" || position === "sticky") element.parentNode.removeChild(element);
            });

            document.documentElement.style.overflow = "auto";
            document.body.style.overflow = "auto";
          '')

          (mkScriptlet "Copy Paste Restrictions" /* javascript */ ''
            ["copy", "cut", "paste", "selectstart", "contextmenu", "dragstart"].forEach((eventName) => {
              document.addEventListener(eventName, (event) => event.stopPropagation(), true);
            });

            document.querySelectorAll("*").forEach((element) => {
              element.style.userSelect = "auto";
              element.style.webkitUserSelect = "auto";
            });
          '')
        ])

        (mkFolder "Toggle" (
          let
            mkIndication = text: /* javascript */ ''
              let indication = document.body.appendChild(document.createElement("div"));
              indication.textContent = ${text};

              Object.assign(indication.style, {
                position: "fixed",
                top: "0",
                left: "0",

                zIndex: "calc(infinity)",

                padding: "8px 16px",
                borderRadius: "8px",

                colorScheme: "light dark",
                background: "Canvas",
                color: "CanvasText",
                font: "14px/1 system-ui",

                pointerEvents: "none",
              });

              indication.animate(
                [
                  { opacity: 1, offset: 0.6, easing: "cubic-bezier(0.4, 0, 0.2, 1)" },
                  { opacity: 0, offset: 1 },
                ],
                { duration: 1500, fill: "forwards" },
              )
              .finished
              .then(() => indication.remove());
            '';
          in
          [
            (mkScriptlet "Password Inputs" /* javascript */ ''
              let shown = false;

              document.querySelectorAll("input").forEach((input) => {
                if (input.type === "password") {
                  input.dataset.wasPassword = "";
                  input.type = "text";
                  shown = true;
                } else if ("wasPassword" in input.dataset) {
                  delete input.dataset.wasPassword;
                  input.type = "password";
                }
              });

              ${mkIndication /* javascript */ ''"Passwords " + (shown ? "shown" : "hidden")''}
            '')

            (mkScriptlet "Design Mode" /* javascript */ ''
              document.designMode = document.designMode === "on" ? "off" : "on";

              ${mkIndication /* javascript */ ''"Design mode " + document.designMode''}
            '')

            (mkScriptlet "Selections" /* javascript */ ''
              let enabler = (window.__forceSelection ??= Object.assign(document.createElement("style"), {
                textContent: `
                  *, *::before, *::after { user-select: text !important; }
                  [data-force-selection-before]::before { content: none !important; }
                  [data-force-selection-after]::after { content: none !important; }
                `,
                stop: (event) => event.stopPropagation(),
              }));

              if (!enabler.isConnected) {
                document.head.appendChild(enabler);

                ["copy", "cut", "paste", "selectstart", "contextmenu", "dragstart"].forEach((eventName) => {
                  document.addEventListener(eventName, enabler.stop, true);
                });

                /* Generated content (::before/::after) is unselectable,
                   so replace it with real text nodes and suppress the originals. */
                document.querySelectorAll("*").forEach((element) => {
                  [
                    ["::before", "data-force-selection-before", "afterbegin"],
                    ["::after", "data-force-selection-after", "beforeend"],
                  ].forEach(([pseudo, attribute, position]) => {
                    let content = getComputedStyle(element, pseudo).content.match(/^"(.*)"$/s)?.[1];
                    if (content == null) return;

                    element.setAttribute(attribute, "");
                    element.insertAdjacentElement(position, Object.assign(document.createElement("span"), {
                      className: "force-selection-pseudo",
                      textContent: content,
                    }));
                  });
                });
              } else {
                enabler.remove();

                ["copy", "cut", "paste", "selectstart", "contextmenu", "dragstart"].forEach((eventName) => {
                  document.removeEventListener(eventName, enabler.stop, true);
                });

                document.querySelectorAll(".force-selection-pseudo").forEach((span) => span.remove());
                document.querySelectorAll("[data-force-selection-before], [data-force-selection-after]").forEach((element) => {
                  element.removeAttribute("data-force-selection-before");
                  element.removeAttribute("data-force-selection-after");
                });
              }

              ${mkIndication /* javascript */ ''"Selections " + (enabler.isConnected ? "enabled" : "disabled")''}
            '')
          ]
        ))
      ];

    # SEARCH
    DefaultSearchProviderEnabled = true;
    DefaultSearchProviderName = "Kagi";
    DefaultSearchProviderSearchURL = "https://kagi.com/search?q={searchTerms}";
    DefaultSearchProviderSuggestURL = "https://kagi.com/api/autosuggest?q={searchTerms}";
    SearchSuggestEnabled = true;
  };

  preferences = {
    helium.completed_onboarding = true;
    helium.services.user_consented = true;

    helium.browser.layout = 2; # Vertical.
    helium.browser.rounded_frame = false;

    helium.browser.new_tab_next_to_active = true;

    bookmark_bar.show_on_all_tabs = true;
    bookmark_bar.show_tab_groups = false;

    download.prompt_for_download = true; # Ask where to save each time.
  };
in
{
  flake.homeModules.desktop = self.homeModules.helium;
  flake.homeModules.helium =
    { lib, pkgs, ... }:
    let
      inherit (lib.modules) mkIf;
      inherit (pkgs.stdenv.hostPlatform) isDarwin isLinux system;

      defaultPreferences = {
        type = "copy";
        text = toJSON preferences;
      };
    in
    {
      # PACKAGES
      packages = singleton inputs.helium.packages.${system}.default;

      # XDG FILES
      xdg.config.files."net.imput.helium/Default/Preferences" = mkIf isLinux defaultPreferences;

      xdg.mime-apps.default-applications =
        mkIf isLinux
        <| flip genAttrs (const "helium.desktop") [
          "application/pdf"
          "application/rdf+xml"
          "application/rss+xml"
          "application/xhtml+xml"
          "application/xhtml_xml"
          "application/xml"
          "image/gif"
          "image/jpeg"
          "image/png"
          "image/webp"
          "text/html"
          "text/xml"
          "x-scheme-handler/http"
          "x-scheme-handler/https"
        ];

      # DARWIN FILES
      files."Library/Application Support/net.imput.helium/Default/Preferences" =
        mkIf isDarwin defaultPreferences;
    };

  flake.nixosModules.desktop = self.nixosModules.helium;
  flake.nixosModules.helium = {
    environment.etc."chromium/policies/managed/policies.json".text = toJSON policy;
  };
}
