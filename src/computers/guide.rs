//! The ssh setup guide the add computer form shows on `ctrl-g` (terminal app and web
//! page): what to do on the other computer and on this one before the check can pass.
//! A line that starts with `## ` is a heading; one that starts with spaces is indented
//! by them, also where it wraps. The web page keeps the same lines
//! (`web/src/lib/computer.ts`, `SSH_GUIDE`); its test holds them to these.

pub const SSH_GUIDE: &[&str] = &[
    "## On the other computer (the one you add)",
    "1. Make sure Remote Login is on (it is off by default on a Mac): System Settings > General > Sharing > Remote Login. Check with `sudo systemsetup -getremotelogin`.",
    "   On Linux, install and start the ssh server instead:",
    "   Debian or Ubuntu: `sudo apt install -y openssh-server`",
    "      then `sudo systemctl enable --now ssh`",
    "   Fedora: `sudo dnf install -y openssh-server`",
    "      then `sudo systemctl enable --now sshd`",
    "   Arch: `sudo pacman -S --needed openssh`",
    "      then `sudo systemctl enable --now sshd`",
    "2. Note its user and address: `whoami` and `hostname` (for example me and mini.local).",
    "3. Install millhouse there, then run `millhouse serve --detach` once: it makes the server token and starts the server.",
    "4. Install claude and osh there too, so its agents can run.",
    "## On this computer",
    "5. Make a key if you have none: `ssh-keygen -t ed25519`",
    "6. Copy it over (asks the other computer's password once): `ssh-copy-id me@mini.local`",
    "7. Keep it in the ssh agent: `ssh-add --apple-use-keychain ~/.ssh/id_ed25519`",
    "8. Test: `ssh me@mini.local true` must finish without asking anything.",
    "## Then, in this form",
    "9. name: any short name (mini). ssh: me@mini.local, or a Host of ~/.ssh/config.",
    "10. A program ssh cannot find there: give the path that `command -v <program>` prints on that computer.",
    "Not on the same network? Use an address both computers reach, for example a Tailscale name.",
];

/// The guide's line `l` as shown: its text, and whether it is a heading.
pub fn line(l: &str) -> (&str, bool) {
    match l.strip_prefix("## ") {
        Some(h) => (h, true),
        None => (l, false),
    }
}
