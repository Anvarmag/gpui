gpui: Redraw only the changed region when a step uses `EffectBinding::FramePixel`
to write to `EffectTarget::Kept`. Use `EffectBinding::Frame` if later steps
sample those pixels at different positions.
