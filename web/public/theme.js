// Runs before the first paint: colours and language must not jump. A file of
// its own, since the policy of the page forbids scripts inside it.
{
  const [look, lang] = (/(?:^|; )xfdr=([\w.-]*)/.exec(document.cookie)?.[1] ?? '').split('.');
  const light = look === 'light' || (look !== 'dark' && matchMedia('(prefers-color-scheme: light)').matches);
  document.documentElement.dataset.look = light ? 'light' : 'dark';
  if (lang && lang !== 'system') document.documentElement.lang = lang;
}
