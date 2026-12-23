# browser-url

🚀 A Rust library for extracting the active browser's URL using native platform APIs.

Fast, lightweight, and easy-to-use — get the URL from the currently focused browser window in sub-millisecond time.

## ✨ Features

- ⚡ **Ultra Fast** — Uses native platform APIs (UI Automation on Windows) for sub-millisecond extraction
- 🌐 **Multi-Browser** — Chrome, Firefox, Brave, Zen (more coming soon)
- 🖥️ **Cross-Platform** — Windows (full support), macOS & Linux (planned)

## 📦 Installation

Add to your `Cargo.toml`:

```toml
[dependencies]
browser-url = "0.1.0"
```

Or via the CLI:

```bash
cargo add browser-url
```

## 🔧 API

Vantyr's copy keeps only what a background poller needs:

- `active_browser()` says which browser, if any, owns the focused window. Upstream's
  `get_active_browser_url()` asked this twice per call and is gone.
- `UrlReader::read()` (Windows) reads the address bar of one window. It starts at that window
  instead of searching the whole desktop, and remembers the address bar it found, so the next
  read is a single property query.

### Supported Browsers

| Browser | Windows | macOS | Linux |
| ------- | ------- | ----- | ----- |
| Chrome  | ✅      | ⏳    | ⏳    |
| Firefox | ✅      | ⏳    | ⏳    |
| Zen     | ✅      | ⏳    | ⏳    |
| Brave   | 🔜      | ⏳    | ⏳    |
| Edge    | 🔜      | ⏳    | ⏳    |
| Safari  | —       | ⏳    | —     |
| Opera   | 🔜      | ⏳    | ⏳    |
| Vivaldi | 🔜      | ⏳    | ⏳    |

✅ Supported &nbsp; 🔜 Detected, extraction coming &nbsp; ⏳ Planned &nbsp; — N/A

## 🤝 Contributing

Contributions are welcome! Here's how to get started:

1. Clone the repository
2. Install Rust (1.90+)
3. Run: `cargo build`
4. Submit a pull request

### Roadmap

- [ ] Test and Verify: Brave / Edge / Vivaldi URL extraction on Windows
- [ ] macOS support
- [ ] Linux support
- [ ] Incognito / private mode detection

## 🙏 Acknowledgements

This project builds on the shoulders of these excellent crates:

- **[browser-info](https://github.com/frkavka/browser-info)** — Inspiration for the project's scope and API design around browser information retrieval.
- **[active-win-pos-rs](https://crates.io/crates/active-win-pos-rs)** — Cross-platform active window detection. Used to identify the focused window before extracting browser info.
- **[uiautomation](https://crates.io/crates/uiautomation)** — Rust bindings for Windows UI Automation. Powers the URL extraction from browser address bars on Windows.

## 📄 License

Licensed under the MIT License. See [LICENSE](LICENSE) for details.

---

<div align="center">
  <sub>Built with ❤️ by <a href="https://github.com/KrishnaV2">Krishna</a></sub>
</div>
