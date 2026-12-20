# Lightair's words in English: the source every other language is translated from
# (docs/plans/localisation.md). A message is added here first; `cargo xtask l10n-check` checks
# that every key the code uses is here and that other languages use only these placeholders.

## Numbers and times (l10n::duration)

# A duration over an hour: hours and minutes.
duration-hm = { $hours } h { $minutes } min
# Under an hour: minutes and seconds.
duration-ms = { $minutes } min { $seconds } s
# Under a minute.
duration-s = { $seconds } s

## Help menu

help-copy-system-info = Copy System Info
