# ComboBox selection — before / after

Firefox 162.0.1, 1024 × 850, with the actual Operator Console model-provider `FieldForm` and shared ComboBox, rendered in an isolated local fixture. The configuration and gateway responses are synthetic; no real accounts, credentials, or provider requests were used.

Both screenshots follow the same click on model `nova`.

- `before.png`: master `cc9824722f79856addcd65b94867b2ca4470bb93`; the selection commits, but the list stays open.
- `after.png`: fix `ee11ca930621694e87eda3e735a2015f86c10f92`; the selected value remains and the focused input's list closes.

Raw screenshot SHA-256:

- before.png: `1c922f22e628dfafc2d30d6006c8dc076ca55b9ccb713b147255a71638605643`
- after.png: `2c91a42e0ede31a18fc07389175eeee1f59be75e1a993d810a9b229767affe80`
