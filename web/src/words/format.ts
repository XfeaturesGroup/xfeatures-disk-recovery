/* Numbers, sizes and times the way a language writes them. */

/** Forms of a word after a number: `one` file, `few`, `many`, `other` files. */
export type Forms = Partial<Record<Intl.LDMLPluralRule, string>> & { other: string };

export interface Units {
  sizes: readonly string[];
  perSecond: string;
  today: string;
  yesterday: string;
  hours: Forms;
  minutes: Forms;
  seconds: Forms;
  moment: string;
}

const DAY = 86_400_000;

export function format(lang: string, u: Units) {
  // The same language may write dates in several ways, and the browser knows
  // which one its owner is used to.
  const locale = navigator.languages.find((l) => l.toLowerCase().split('-')[0] === lang) ?? lang;
  const rules = new Intl.PluralRules(locale);
  const whole = new Intl.NumberFormat(locale);
  const tenth = new Intl.NumberFormat(locale, { minimumFractionDigits: 1, maximumFractionDigits: 1 });
  const share = new Intl.NumberFormat(locale, { style: 'percent' });
  const maker = (o: Intl.DateTimeFormatOptions) => {
    const f = new Intl.DateTimeFormat(locale, o);
    // Russian puts « г.» after a year, which only takes room. The last sign of
    // «12月31日» is a part of the date.
    return (t: number) => {
      const p = f.formatToParts(t);
      if (p.at(-1)?.type === 'literal' && /^\s/.test(p.at(-1)!.value)) p.pop();
      return p.map((x) => x.value).join('');
    };
  };
  const [day, dayYear] = [maker({ day: 'numeric', month: 'long' }), maker({ day: 'numeric', month: 'long', year: 'numeric' })];
  const [month, monthYear] = [maker({ month: 'long' }), maker({ month: 'long', year: 'numeric' })];
  const [year, time, second] = [maker({ year: 'numeric' }), maker({ hour: 'numeric', minute: '2-digit' }), maker({ hour: 'numeric', minute: '2-digit', second: '2-digit' })];

  const num = (n: number) => whole.format(n);
  const word = (n: number, forms: Forms) => forms[rules.select(n)] ?? forms.other;
  // A number stays on one line with what it counts.
  const count = (n: number, forms: Forms) => `${num(n)}\u00a0${word(n, forms)}`;
  const bytes = (n: number) => {
    let i = 0;
    for (; n >= 1000 && i < u.sizes.length - 1; i++) n /= 1024;
    return `${i === 0 || n >= 100 ? num(Math.round(n)) : tenth.format(n)}\u00a0${u.sizes[i]}`;
  };
  const midnight = (t: number) => new Date(t).setHours(0, 0, 0, 0);
  const isThisYear = (t: number) => new Date(t).getFullYear() === new Date().getFullYear();
  const date = (t: number) => (isThisYear(t) ? day(t) : dayYear(t));
  const dayWord = (t: number) => {
    const ago = Math.round((midnight(Date.now()) - midnight(t)) / DAY);
    return ago === 0 ? u.today : ago === 1 ? u.yesterday : date(t);
  };
  const lasts = (s: number) =>
    s >= 5400 ? count(Math.round(s / 3600), u.hours) : s >= 90 ? count(Math.round(s / 60), u.minutes) : s >= 50 ? count(1, u.minutes) : count(Math.max(5, Math.round(s / 5) * 5), u.seconds);
  return {
    num,
    word,
    /** Between two sentences. */
    stop: lang === 'zh' || lang === 'ja' ? '。' : '. ',
    count,
    bytes,
    percent: (n: number) => share.format(Math.floor(n) / 100),
    speed: (n: number) => bytes(n) + u.perSecond,
    date,
    /** `today, 9:14` */
    when: (t: number) => `${dayWord(t)}, ${time(t)}`,
    clock: second,
    /** The shortest name for a stretch of time: a day, a month, a year. */
    span: (from: number, to: number) => {
      const [a, b] = [new Date(from), new Date(to)];
      if (a.toDateString() === b.toDateString()) return dayWord(from);
      if (a.getFullYear() !== b.getFullYear()) return `${year(from)}–${year(to)}`;
      if (a.getMonth() !== b.getMonth()) return isThisYear(from) ? `${month(from)}–${month(to)}` : year(from);
      return isThisYear(from) ? month(from) : monthYear(from);
    },
    /** Rounded the way people say it, for what is ahead. */
    lasts,
    /** For what is over: to the second while it is short. */
    took: (s: number) => (s < 1 ? u.moment : s < 60 ? count(Math.floor(s), u.seconds) : lasts(s)),
  };
}

export type Format = ReturnType<typeof format>;
