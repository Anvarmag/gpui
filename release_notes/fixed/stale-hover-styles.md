gpui: Hover styles on copies of the same view now settle even when those
copies share element state. A key press, pointer exit or change to a
paint-only hover style no longer triggers a redundant layout frame.
