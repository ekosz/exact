#!/usr/bin/env bun
// Build an app's Linux host, the development build the agent drives (LLP 1086;
// LLP 1107 builds the same crate for Android):
//   bun scripts/build-linux.mjs <app>      then: bun scripts/agent.mjs linux --app <app> …
// An app outside this checkout is named by EXACT_APP_DIR, as its exact.mjs sets it.
import { spawnSync } from 'node:child_process';
import { bakeTarget, bakeWatchEnv, buildBake, cargoEnvironment, carriesWebView, gpuModules, HOST_DEV, linuxBinary, linuxBuild, linuxWebArgs, linuxWebProduct, resolveApp } from './app.mjs';
import { linuxBin } from './app-shells.mjs';
import { placeLibrary, prepareLibrary } from './package-libraries.mjs';
import { guardFlags, reportBuilt } from './help.mjs';
import { desktopEntry } from './desktop-entry.mjs';
import { unclaimedNote } from './links.mjs';
import { recordBuiltSettings } from '../js/bake/src/__exact_env.mjs';
import { applyScaledBuildJobs, withSlotSync } from './build-slots.mjs';
import { copyFileSync, existsSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';

const [name] = guardFlags('linux', process.argv.slice(2));
if (!name) {
  console.error('usage: bun scripts/build-linux.mjs <app>   (then: bun scripts/agent.mjs linux --app <app> …)');
  process.exit(2);
}
const app = resolveApp(name);
// An app with no Linux host is refused before Cargo runs; the build makes the host alone, the binary it names.
let bin;
try { bin = linuxBin(app); } catch (error) { console.error(error.message); process.exit(1); }
const binary = linuxBinary(app, bin), [cmd, ...args] = linuxBuild(app, bin);
// A package's prebuilt library, fetched and checked before Cargo links it (LLP 1154 D3).
let library;
try { library = prepareLibrary(app.dir, bakeTarget('linux')); } catch (error) { console.error(error.message); process.exit(1); }
// With what its bake watches named (`bakeWatchEnv`): unset, an absent settings file is a watched input that is gone.
let built, web = null;
withSlotSync('native-build', { label: `${app.name} (linux)`, worktree: app.dir }, () => {
  const { env: buildEnv } = applyScaledBuildJobs({ ...process.env, ...bakeWatchEnv(app), CARGO_TARGET_DIR: app.target });
  // What the build's plan can make; a build with no bake can change its plan, as a development build does.
  let bake = { trust: buildEnv.EXACT_UPDATE_TRUST ?? 'development' };
  if (app.hasGpu || gpuModules(app.manifest, 'linux').length) {
    try { bake = buildBake(app, 'linux', bakeTarget('linux'), { profile: HOST_DEV, env: buildEnv }); built = { status: 0 }; }
    catch (error) { console.error(error.message); built = { status: 1 }; }
  } else built = spawnSync(cmd, args, { cwd: app.workspace ?? app.dir, env: cargoEnvironment(buildEnv), stdio: 'inherit' });
  // The iframe's web module (`host/linux/web`), from this checkout, for the host's target and profile; none for a host
  // built for another system.
  const webArgs = linuxWebArgs(app);
  if (built.status === 0 && webArgs && carriesWebView(bake)) {
    const module = spawnSync('cargo', webArgs, { cwd: resolve(import.meta.dir, '..'), env: cargoEnvironment(buildEnv), stdio: ['ignore', 'pipe', 'inherit'], encoding: 'utf8' });
    web = module.status === 0 ? linuxWebProduct(module.stdout) : null;
    if (!web) { console.error('Cargo built no libexact_web.so for the iframe web module'); built = { status: 1 }; }
  }
});
if (built.status === 0) {
  if (!existsSync(binary)) { console.error(`the Linux build did not make ${binary}`); process.exit(1); }
  // Its desktop entry beside it, with the manifest's shortcuts as actions (LLP 1133.023 D17).
  const entry = resolve(dirname(binary), `${app.id}.desktop`);
  // Beside the executable, where its run path ($ORIGIN, or @executable_path on a Mac) finds it.
  if (library) placeLibrary(library, dirname(binary));
  // Beside it too, where the host opens it the first time the tree has a frame.
  if (web && dirname(web) !== dirname(binary)) copyFileSync(web, resolve(dirname(binary), 'libexact_web.so'));
  writeFileSync(entry, desktopEntry(app, binary));
  // What it inlined of each setting (LLP 1153 D4), bound to the executable this build linked.
  recordBuiltSettings(binary, app);
  console.log(binary);
  console.log(entry);
  const unclaimed = unclaimedNote(app.manifest, 'linux');
  if (unclaimed) console.error(unclaimed);
  if (process.argv.includes('--json')) reportBuilt({ path: binary, target: 'linux', trust: process.env.EXACT_UPDATE_TRUST ?? 'development' });
}
process.exit(built.status ?? 1);
