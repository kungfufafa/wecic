import { readFileSync } from 'node:fs';

/**
 * A MiniJinja view's source with included partials expanded recursively.
 * A page whose script is split into partials (the Beranda's in
 * resources/views/dashboard/scripts, other pages' in <view>/scripts) then
 * reads as one script, exactly as written before the split, so tests can
 * slice and run it as before.
 *
 * @param {string} name A view path under resources/views without `.html`, e.g. `dashboard` or `announcements/index`.
 * @returns {string}
 */
export function viewSource(name) {
    return expandIncludes(readView(name.replaceAll('.', '/')));
}

function readView(path) {
    return readFileSync(new URL(`../../../resources/views/${path}.html`, import.meta.url), 'utf8');
}

function expandIncludes(source) {
    return source.replace(/\{#[\s\S]*?#\}/g, '').replace(/\{% include "([\w/-]+)\.html" %\}\n?/g, (_, view) => expandIncludes(readView(view)).trimStart());
}
