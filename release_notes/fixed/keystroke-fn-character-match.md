gpui: Preserve `fn` when matching a shortcut against the character produced by
a keystroke. For example, `fn-alt-s->ß` matches `fn-ß` but no longer matches `ß`.
