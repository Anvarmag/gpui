gpui_platform_linux: On X11, give the input method time to answer a new key
after a window closes or the input method reconnects, so queued clicks
do not get ahead of typed text.
