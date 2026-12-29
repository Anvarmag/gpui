gpui: `Window::draw` now clears the element arena automatically at the end of
the outermost draw, including when it unwinds. Existing calls to
`window.draw(cx).clear(cx)` still work and can be shortened to `window.draw(cx)`.
