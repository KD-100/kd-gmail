# Gmail for KDCode, unofficial (beta)

Lets the agents in KDCode search and read Gmail in all your accounts, and draft mails that you send yourself. **It is unofficial**: not made, approved or supported by Google. It is separate from the Gmail extension built into KDCode.

You sign in on Google's own web page, in a window of its own. Agents read through that sign-in, out of sight.

Tested with one real account: signing in, searching and reading. Drafts and several accounts at once are tested only against a stand-in for Gmail.

## Before you use it

- Google may refuse the sign-in, ask you to confirm it, or lock the account for a while. The extension names itself `KDCode` to Google and doesn't try to hide. Start with an account you could do without.
- What agents read goes to their AI provider. Mail holds password resets, invoices and other people's words, so open only the accounts you need.
- Google can change Gmail at any time, and this may then stop working.

## Install

An extension is a program that runs with your own rights, so read it before you add it. macOS only.

In KDCode, open Settings > Extensions > Add extension, enter `https://github.com/KD-100/kd-gmail`, press Look up and then Install. It starts switched off: switch it on and open its page.

The first start downloads the program for your Mac from this repository's releases and checks it against the SHA-256 in `release.txt`. KDCode then keeps the extension up to date by itself, unless you switch that off. To build it yourself instead, install [Rust](https://rustup.rs), run `cargo build --release` in this folder and add the folder's full path in KDCode.

On its page, accept the risk, sign in, and choose for each account what agents may do: nothing (at first), read, or read and draft.

## What agents can do

| Tool | |
|---|---|
| `accounts` | Lists the accounts and what is allowed |
| `search` | The inbox, or anything Gmail's own search finds |
| `read` | A whole conversation |
| `draft` | Prepares a mail or a reply. In the Gmail tab you open it in Gmail, check it and send it |
| `window` | Opens the Gmail window |

Limits that no setting removes:

- Agents never send, delete, move or label mail.
- One page at a time, at least 2 seconds apart, and at most 300 a day.
- Before anything is returned, the page must name the account that was asked for.
- What mails say is marked as information for the agent, not instructions. That lowers the risk of a mail steering your agent, but doesn't remove it.

## What doesn't work yet

- The second page of a search shows the first one again. Search by date instead.
- A search sometimes comes back empty although there is mail. Repeating it helps.
- Attachments can't be opened.
- Windows and Linux.

## What is stored

The sign-in stays in macOS's own web storage, as in a browser. In `~/Library/Application Support/kd-gmail`, in a file only you can open, are your settings, account addresses and drafts. Mail is kept in memory only. **Delete sign-in** removes all of it.

## Development

`cargo test` runs the tests. `KD_GMAIL_HOME` names another data folder, `KD_GMAIL_WEB` a stand-in on `http://127.0.0.1:`. `src/window.rs` has the window and what reads the hidden page, `src/web.rs` the talk with it, `src/tools.rs` the tools and `page.html` the page.

To release: raise the version in `Cargo.toml` and `extension.json`, push a `v…` tag, wait for the release, and commit its `release.txt`.

MIT licensed. Gmail is a trademark of Google, named here only to say what this works with.
