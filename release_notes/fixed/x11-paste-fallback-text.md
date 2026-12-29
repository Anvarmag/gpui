gpui_platform_linux: On X11, keep trying other clipboard formats when a
`TEXT` or `text/plain` reply contains invalid UTF-8. This lets users paste
an available image even when the accompanying text is damaged.
