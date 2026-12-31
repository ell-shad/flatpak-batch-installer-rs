# Flatpak output fixtures

Expected output for the Flatpak calls the app makes. The files follow the real
output formats described in `REVIEW-ROADMAP.md` (T0, T1, T2): `remote-info`
prints `Download:` and `Installed:` on 1.14 and 1.16, and permissions come from
`remote-info --show-metadata`, which prints an app keyfile.

The files were written from the review notes and upstream formats. They were
not captured from a live Flatpak binary on this machine because Flatpak is not
installed here. Recapture them with Appendix A of `REVIEW-ROADMAP.md` and
`LC_ALL=C.UTF-8` when a Flatpak 1.14.x and 1.16.x machine is available.
