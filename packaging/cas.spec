%global debug_package %{nil}

Name:           cas
Version:        0.1.44
Release:        2
Summary:        ChatGPT account switcher for Codex
License:        Unlicense
Source0:        cas
Source1:        LICENSE
Source2:        cachat

%description
CAS stores multiple Codex ChatGPT credentials under the current user's
.codex/cas directory and switches the active .codex/auth.json credential.

%package -n cachat
Version:        0.1
Release:        14
Summary:        Streaming terminal chat using saved CAS logins
Requires:       cas%{?_isa} >= 0.1.43
Recommends:     (wl-clipboard or xclip)

%description -n cachat
Codex Account Chat is a streaming multi-turn chat client with image input,
image generation, web search, context compaction, and per-turn token usage.

%prep

%build

%install
install -Dpm0755 %{SOURCE0} %{buildroot}%{_bindir}/cas
install -Dpm0755 %{SOURCE2} %{buildroot}%{_bindir}/cachat
install -Dpm0644 %{SOURCE1} %{buildroot}%{_licensedir}/%{name}/LICENSE

%files
%{_bindir}/cas
%license %{_licensedir}/%{name}/LICENSE

%files -n cachat
%{_bindir}/cachat

%changelog
* Thu Nov 26 2026 CAS Project <cas@localhost> - 0.1-14
- Add /delete session selection and safe session removal to cachat

* Wed Nov 25 2026 CAS Project <cas@localhost> - 0.1.44-1
- Add catalog-aware Standard, Fast and Ultrafast speed selection in cachat 0.1-13
- Persist requested speed and report the upstream response service tier

* Sat Nov 21 2026 CAS Project <cas@localhost> - 0.1.44-1
- Package the cachat account-authenticated chat client as a separate RPM
- Share the localized account selector and terminal styling in cachat 0.1-2
- Make web search available during regular chat in cachat 0.1-3
- Save must, optional, or disable search mode per session in cachat 0.1-4
- Request and stream upstream reasoning summaries in cachat 0.1-5
- Show the current search and summary modes in their selectors in cachat 0.1-6
- Add a usage panel and inline pasted image tags in cachat 0.1-7
- Edit image tags as atomic units and save model preferences in cachat 0.1-8
- Keep the terminal composer active during streaming in cachat 0.1-9
- Prefer WebSockets with retry and SSE fallback, and preserve interrupted turns in cachat 0.1-10
- Add up and down cursor movement in the cachat 0.1-11 composer
- Render Markdown in the terminal and preserve the literal prompt in cachat 0.1-12

* Fri Nov 20 2026 CAS Project <cas@localhost> - 0.1.43-1
- Add GPT-6.2 Astra, GPT-6.2 Sol and GPT-6.1 Terra usage estimates
- Separate per-model API and subscription context and service-tier pricing

* Wed Nov 04 2026 CAS Project <cas@localhost> - 0.1.42-2
- Publish a distribution-neutral RPM release without the Fedora dist tag

* Tue Oct 20 2026 CAS Project <cas@localhost> - 0.1.42-1
- Remove dimmed explanatory parentheses from detailed subscription/API Key headings

* Tue Oct 20 2026 CAS Project <cas@localhost> - 0.1.41-1
- Price explicit API-key /responses requests at API Standard reference rates
- Default unknown historical authentication to Codex subscription reference pricing
- Separate API Key and subscription usage and price totals in detailed display
- Preserve compact summary layout and JSONL edit/compaction deduplication

* Tue Oct 20 2026 CAS Project <cas@localhost> - 0.1.40-1
- Exclude inherited quota snapshots from edited Codex history_base rollouts
- Ignore context-compaction state snapshots without losing completed responses

* Tue Oct 20 2026 CAS Project <cas@localhost> - 0.1.39-1
- Keep automatic status refresh before account selection
- Persist rotated OAuth credentials immediately, even when usage or model checks fail
- Guard active auth against concurrent Codex account switches
- Treat usage API HTTP 403 as unknown credential validity instead of revoked auth

* Thu Oct 08 2026 CAS Project <cas@localhost> - 0.1.38-1
- Accept --summary and --detailed as global flags before or after subcommands
- Open the usual CAS main menu for cas --detailed and cas --summary
- Preserve the requested usage display mode when selected through that menu
- Keep usage/cost/price aliases, date picker, and exact JSON behavior unchanged

* Thu Oct 08 2026 CAS Project <cas@localhost> - 0.1.37-1
- Add --summary and --detailed display modes to usage, cost, and price
- Default to compact K/M/B token counts and compact token averages
- Hide per-model usage, per-model pricing, and scan warnings in summary mode
- Preserve full exact numbers, detailed breakdowns, and warnings with --detailed
- Keep --json complete and lossless regardless of display mode

* Thu Oct 08 2026 CAS Project <cas@localhost> - 0.1.36-1
- Display per-model tool-call averages, cache hit rate, and average response output
- Define new input as total input minus cached reads, including cache writes
- Account for the published 25% cache-write uplift on GPT-5.6 and later models
- Distinguish missing cache-write counters from confirmed zero; exclude unsafe estimates
- Show the already-included cache-write uplift in total and per-model USD prices

* Thu Oct 08 2026 CAS Project <cas@localhost> - 0.1.35-1
- Register only separate CLI names and aliases, never slash-joined commands
- Add independent usage, cost, price aliases and update help for all command groups
- Reorder local usage output into model, totals, cache hit, averages, speed, and prices
- Count unique tool invocations associated with billable responses without counting tool outputs

* Thu Oct 08 2026 CAS Project <cas@localhost> - 0.1.34-1
- Display the actual active auth and its plan in switch and delete selectors
- Highlight the active account; mark the active delete row as protected
- Require explicit confirmation to stop Codex before deleting active auth
- Remove the active auth.json and saved credential together, clearing active state
- Keep non-active deletion unchanged and block active deletion in non-TTY mode

* Thu Oct 08 2026 CAS Project <cas@localhost> - 0.1.33-1
- Wrap all CLI selector arrow-key navigation from the first row to the last
- Apply the same wrap-around behavior to manual usage date field selection
- Preserve Enter confirmation, Esc cancellation, and inline terminal redraw

* Thu Oct 08 2026 CAS Project <cas@localhost> - 0.1.32-1
- Use the existing inline account-selector style for usage date ranges
- Show presets in one vertical list with arrow-key selection and manual entry
- Keep manual start/end fields inline without alternate-screen or full-screen clear

* Thu Oct 08 2026 CAS Project <cas@localhost> - 0.1.31-1
- Add keyboard-driven usage time-range picker: 1d, 24h, 3d, 7d, 1m, all
- Add two-page manual start/end date editor with yyyy/mm/dd/hh/mm fields
- Filter token and price aggregations by per-response timestamp in local time
- Keep --json and noninteractive scans compatible with previous all-time behavior

* Thu Oct 08 2026 CAS Project <cas@localhost> - 0.1.30-1
- Color local usage/price fields and values consistently with account status
- Remove speculative requested-tier USD charges and JSON fields
- Keep Standard API reference pricing and the logged request-tier breakdown

* Thu Oct 08 2026 CAS Project <cas@localhost> - 0.1.29-1
- Add local read-only Codex JSONL usage and API-equivalent USD price estimates
- Match GPT-5.2 through GPT-6.1 model IDs exactly, with cache and long-context pricing
- Report requested Fast tier separately from unobserved server-executed tier

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.28-1
- Add concurrent test/refresh command for all saved ChatGPT credentials
- Send a clean streaming hello to gpt-6-luna at the lowest advertised reasoning effort
- Print model responses, or redacted request headers when a request fails

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.27-1
- Color status and account-selector fields by semantic segment
- Render remaining usage on a smooth red-yellow-green 0-100 percent gradient
- Keep redirected output and NO_COLOR output free of ANSI escapes

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.26-1
- Show the local reset date and time next to 5-hour and long-window usage limits

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.25-1
- Rename selector cancel row to No changes / 不做更改 to avoid implying CAS exits

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.24-1
- Remove all Windows-specific source and build configuration
- Drop legacy platform-specific process-name compatibility and use direct Unix filesystem semantics

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.23-1
- Scan the live .codex/auth.json during status and report the effective account
- Use a stable read for current-account detection instead of trusting registry state

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.22-1
- Shorten switch success output in Chinese and English

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.21-1
- Deduplicate locale detection between core and CLI
- Merge the two interactive menu implementations into one renderer
- Remove the unused hex dependency and the CLI's redundant sys-locale dependency

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.20-1
- Remove ineffective startup HEAD prewarm after benchmarking showed no latency improvement
- Keep unconditional process-wide HTTP client initialization and connection pooling

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.19-1
- Prewarm the ChatGPT usage HTTPS connection in the background at process startup
- Reuse the warmed HTTP/2 connection for later account usage queries

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.18-1
- Initialize one process-wide HTTP client immediately at startup
- Reuse its connection pool for usage, refresh, and login requests

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.17-1
- Keep command keys untranslated in the localized interactive main menu

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.16-1
- Detect the operating-system locale and use Simplified Chinese for zh locales
- Keep English for non-Chinese locales and remove OK prefixes from success output

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.15-1
- Open an interactive main menu when cas is run without a subcommand
- Put Status first and Help last; use Esc or Ctrl-C to leave the main menu

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.14-1
- Refresh multiple account usage probes concurrently
- Commit one registry update per batch instead of once per account

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.13-1
- Fix interactive selectors leaving duplicate frames after arrow-key navigation
- Track wrapped terminal rows instead of relying on saved cursor positions

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.12-1
- Refresh usage before printing any account selection list
- Show current 5h and long-window remaining usage on every account row

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.11-1
- Show paired command names in top-level help: switch/enable, import/input, remove/delete
- Add import as an alias of input

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.10-1
- Add enable as a visible alias of switch

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.9-1
- Add delete as a visible alias of remove

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.8-1
- Prefer the official chatgpt_user_id claim over JWT subject ids
- Safely migrate registry entries that stored the legacy JWT sub as userId

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.7-1
- Make login save credentials without switching or stopping Codex
- Identify accounts by user plus workspace instead of workspace alone
- Ignore Linux thread entries and stop the owning Codex Desktop process on switch

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.6-1
- Use a black background and white text on the browser OAuth callback page

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.5-1
- Always print the browser OAuth URL while also opening the default browser

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.4-1
- Open browser OAuth automatically and only print the URL on launch failure

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.3-1
- Make account identity workspace-aware and disambiguate selectors
- Preserve the newest credential when duplicates are discovered

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.2-1
- Add browser OAuth login alongside device-code login

* Fri Oct 02 2026 CAS Project <cas@localhost> - 0.1.1-1
- Add CLI login and interactive account selectors

* Thu Oct 01 2026 CAS Project <cas@localhost> - 0.1.0-1
- Initial RPM package
