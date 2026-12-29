gpui: `ImageSource` now treats strings like `C:\images\logo.png` and
`C:/images/logo.png` as embedded asset names. Pass a `Path` or `PathBuf` to
load an image from disk.
