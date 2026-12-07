# Optional offline three-stem engine

This personal portable build uses the MERL Cocktail Fork MRX checkpoint as an
optional two-thread CPU process. It estimates dialogue, music, and effects
independently. Separation is imperfect and can leave sounds in multiple tracks.
The input clip and previous vocals/background option are unchanged. The model,
Node and ORT are shipped with this bundle: running it does not download weights.

* Original model and weights: merlresearch/cocktail-fork-separation commit
  19b3de827ebc4bfb014570cf92dd32b4ee3b6921, checkpoint
  default_mrx_pre_trained_weights.pth (MIT; see LICENSE-MRX.txt).
* ONNX export: audiojs/mrx at dedc823a0bea2ed085d19e8b7f32589d35169ee8,
  checked by the build and by the sidecar. JS dependencies are locked with npm
  integrity hashes. License notices for the shipped dependencies accompany the app.
