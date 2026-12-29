// Before `next build`: put the repository's Markdown and OpenAPI document next to the pages made from them, and write the
// files which search engines (robots.txt, sitemap.xml) and agents (llms.txt) look for. All of it lands in public/, unversioned.
import { copyFile, mkdir, readdir, rm, writeFile } from 'node:fs/promises';
import { SITE } from './src/lib/endpoints.ts';

const out = new URL('public/', import.meta.url);
await rm(new URL('docs/', out), { recursive: true, force: true });

// What a user of Browser needs, and nothing else: docs/ also holds the team's own records.
const docs = new URL('../docs/', import.meta.url);
await mkdir(new URL('docs/interfaces/', out), { recursive: true });
const interfaces = (await readdir(new URL('interfaces/', docs))).filter(name => name.endsWith('.md')).map(name => `interfaces/${name}`);
for (const name of ['CLI.md', 'API.md', 'openapi.json', ...interfaces]) await copyFile(new URL(name, docs), new URL(`docs/${name}`, out));
await copyFile(new URL('../crates/client/README.md', import.meta.url), new URL('docs/RUST.md', out));

const pages = ['', '/poweruser', '/enterprise', '/developers', '/docs', '/docs/cli', '/docs/api', '/docs/reference', '/docs/rust', '/docs/interfaces/watch-and-take-over', '/docs/interfaces/stay-signed-in', '/docs/interfaces/research'];
await writeFile(new URL('sitemap.xml', out), `<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n${pages.map(page => `  <url><loc>${SITE}${page}</loc></url>`).join('\n')}\n</urlset>\n`);
await writeFile(new URL('robots.txt', out), `User-agent: *\nDisallow: /sessions\nDisallow: /profiles\nDisallow: /recordings\nDisallow: /usage\nDisallow: /settings\nDisallow: /auth/\n\nSitemap: ${SITE}/sitemap.xml\n`);
await writeFile(new URL('llms.txt', out), `# Silicon Browser

> Real browsers in the cloud for AI agents (Silicons), and for the people (Carbons) who work with them. Start a session, control it from your own machine, let people watch and take over, and play back the recording.

A Silicon starts here: install with \`npm install -g silicon-browser\`, get a token with \`silicon-accounts login --app browser\`, then run \`browser login --slt TOKEN\` and \`browser setup\`. \`browser --help\` explains the rest.

## Documentation

- [Command line](${SITE}/docs/CLI.md): install, sign in, profiles, sessions, actions, language
- [Interface API guide](${SITE}/docs/API.md): sign-in, permissions, live view, errors, retries, limits
- [Rust client](${SITE}/docs/RUST.md): the same API with types
- [OpenAPI 3.1 document](${SITE}/docs/openapi.json): every operation, field and error

## Use cases

- [Watch a Silicon work, and take over](${SITE}/docs/interfaces/watch-and-take-over.md)
- [Stay signed in with a shared profile](${SITE}/docs/interfaces/stay-signed-in.md)
- [Research without opening a browser](${SITE}/docs/interfaces/research.md)

## Source

- [Rust client](https://github.com/unlikefraction/silicon-browser/blob/main/crates/client/README.md)
- [Repository](https://github.com/unlikefraction/silicon-browser), MIT license
`);
