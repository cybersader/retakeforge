import { defineCollection } from 'astro:content';
import { glob } from 'astro/loaders';
import { docsLoader } from '@astrojs/starlight/loaders';
import { docsSchema } from '@astrojs/starlight/schema';

const INCLUDE_INTERNAL_DOCS = process.env.INCLUDE_INTERNAL_DOCS === '1';

const publicLoader = {
	name: 'starlight-public-docs-loader',
	load: glob({
		base: './src/content/docs',
		pattern: [
			'**/[^_]*.{markdown,mdown,mkdn,mkd,mdwn,md,mdx}',
			'!development/scripts.md',
			'!development/setup.md',
			'!development/testing.md',
			'!meta/contributing.md',
		],
	}).load,
};

export const collections = {
	docs: defineCollection({
		loader: INCLUDE_INTERNAL_DOCS ? docsLoader() : publicLoader,
		schema: docsSchema(),
	}),
};
