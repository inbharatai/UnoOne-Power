// Vite sets false for every production build. A separate private qualification build needs both mode and explicit opt-in. Only a direct CommonJS unit
// harness or an explicitly opted-in dev server exercises the lab controls.
// Not a substitute for native command denial or dispatch policy.
declare const __LAB_CONTROLS__: boolean;
declare const __SMARTBRIDGE_UI__: boolean;
declare const module: { exports: unknown };
export const labControls = typeof __LAB_CONTROLS__ !== 'undefined'
  ? __LAB_CONTROLS__ === true
  : typeof module === 'object' && !!module.exports;

// Local adapter training is a standard product workflow, independent of lab
// controls. Availability grants no consent or compute: native runtime trust,
// personal-workspace, dataset, base, admission and evaluation gates still apply.
// Keep aligned with beta_scope::LOCAL_TRAINING.
export const localTrainingUi = true;

// SmartBridge is a product capability with its own explicit build switch. It
// must not be coupled to qualification-only controls, and defaults on in the public Vite build with the
// matching native `smartbridge` feature. Standalone tests must opt in explicitly.
export const smartBridgeUi = typeof __SMARTBRIDGE_UI__ !== 'undefined'
  ? __SMARTBRIDGE_UI__ === true
  : false;
