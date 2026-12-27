// Where each Git host has its webhook form, and what to choose there.

export const GIT_HOSTS = [
	{
		name: 'GitHub',
		domains: ['github.com'],
		steps: [
			'Open the repository on GitHub, then Settings → Webhooks → Add webhook.',
			'Payload URL: the address above. Content type: application/json. Secret: the secret above.',
			'Keep SSL verification on and choose “Just the push event”.'
		]
	},
	{
		name: 'GitLab',
		domains: ['gitlab.com'],
		steps: [
			'Open the project on GitLab, then Settings → Webhooks → Add new webhook.',
			'URL: the address above. Secret token: the secret above.',
			'Trigger: Push events only. Keep SSL verification on.'
		]
	},
	{
		name: 'Forgejo or Gitea',
		domains: ['codeberg.org', 'gitea.com'],
		steps: [
			'Open the repository, then Settings → Webhooks → Add webhook, and choose Forgejo or Gitea.',
			'Target URL: the address above. Content type: application/json. Secret: the secret above.',
			'Trigger on: Push events.'
		]
	},
	{
		name: 'Bitbucket',
		domains: ['bitbucket.org'],
		steps: [
			'Open the repository on Bitbucket, then Repository settings → Webhooks → Add webhook.',
			'URL: the address above. Secret: the secret above.',
			'Trigger: Repository push.'
		]
	}
];

/** The host a repository is on, or the first one when its name tells nothing. */
export function gitHost(repository: string): string {
	const domain = URL.canParse(repository) ? new URL(repository).hostname : '';
	const known = GIT_HOSTS.find((h) => h.domains.includes(domain) || domain.startsWith(`${h.domains[0]!.split('.')[0]}.`));
	return (known ?? GIT_HOSTS[0]!).name;
}
