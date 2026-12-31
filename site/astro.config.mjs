// @ts-check
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';

export default defineConfig({
	site: 'https://megasip.dev',
	integrations: [
		starlight({
			title: 'MegaSIP',
			description:
				'A SIP softphone for Linux and Windows, built in Rust, that AI agents can drive to test your VoIP systems.',
			logo: { src: './src/assets/megasip.svg' },
			favicon: '/favicon.svg',
			social: [
				{ icon: 'github', label: 'GitHub', href: 'https://github.com/tmcqueen/megasip' },
			],
			editLink: { baseUrl: 'https://github.com/tmcqueen/megasip/edit/main/site/' },
			components: { Hero: './src/components/Hero.astro' },
			customCss: [
				'@fontsource/ibm-plex-sans/400.css',
				'@fontsource/ibm-plex-sans/400-italic.css',
				'@fontsource/ibm-plex-sans/600.css',
				'@fontsource/ibm-plex-sans-condensed/500.css',
				'@fontsource/ibm-plex-sans-condensed/600.css',
				'@fontsource/ibm-plex-mono/400.css',
				'@fontsource/ibm-plex-mono/500.css',
				'./src/styles/theme.css',
			],
			head: [
				{ tag: 'meta', attrs: { property: 'og:image', content: 'https://megasip.dev/og.png' } },
				{ tag: 'meta', attrs: { name: 'twitter:card', content: 'summary_large_image' } },
			],
			sidebar: [
				{
					label: 'Get started',
					items: [
						'start/introduction',
						'start/install',
						'start/first-call',
						'start/build-from-source',
					],
				},
				{
					label: 'Using MegaSIP',
					items: [
						'guides/accounts-and-windows',
						'guides/command-line',
						'guides/test-signals',
						'guides/preferences',
						'guides/sip-outbound',
						'guides/debug-window',
						'guides/logging',
					],
				},
				{
					label: 'AI agents',
					items: [
						'agents/overview',
						'agents/connect',
						'agents/tools',
						'agents/call-quality',
						'agents/listening',
						'agents/recorded-prompts',
						'agents/talking',
						'agents/safety',
						'agents/unix-socket',
					],
				},
				{
					label: 'Reference',
					items: [
						'reference/command-line',
						'reference/files',
						'reference/packaging',
						'reference/testing',
						'reference/license',
					],
				},
			],
		}),
	],
});
