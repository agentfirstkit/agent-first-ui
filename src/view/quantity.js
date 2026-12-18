// The viewer's locale: the one the page reports in its hello, which every format function, plural and collation
// of the view is computed in. When the page says none, the platform's own languages.
const viewerLocales = () => {
  const tag = typeof afui !== 'undefined' && typeof afui.locale === 'function' ? afui.locale() : '';
  return tag ? [tag] : globalThis.navigator?.languages;
};
const durationInSeconds = {
  nanosecond: 1e-9, microsecond: 1e-6, millisecond: 1e-3, second: 1,
  minute: 60, hour: 3600, day: 86400, week: 604800,
};
const quantityConversions = [
  ['celsius', 'fahrenheit', 1.8, 32],
  ['meter', 'foot', 1 / 0.3048],
  ['kilometer', 'mile', 1 / 1.609344],
  ['centimeter', 'inch', 1 / 2.54],
  ['millimeter', 'inch', 1 / 25.4],
  ['meter', 'yard', 1 / 0.9144],
  ['kilogram', 'pound', 1 / 0.45359237],
  ['gram', 'ounce', 1 / 28.349523125],
  ['liter', 'gallon', 1 / 3.785411784],
  ['milliliter', 'fluid_ounce', 1 / 29.5735295625],
  ['kilometer_per_hour', 'mile_per_hour', 1 / 1.609344],
  ['meter_per_second', 'mile_per_hour', 3600 / 1609.344],
];
function viewerQuantityUnit(unit, locales) {
  const locale = new Intl.Locale(new Intl.NumberFormat(locales).resolvedOptions().locale);
  const region = locale.maximize().region;
  const imperial = unit === 'celsius' || unit === 'fahrenheit'
    ? ['US', 'BS', 'KY', 'PW', 'FM', 'MH', 'LR'].includes(region)
    : region === 'US' || (region === 'GB' && unit.endsWith('_per_hour'));
  for (const [metric, customary, factor, offset = 0] of quantityConversions) {
    if (imperial && unit === metric) return {unit: customary, factor, offset};
    if (!imperial && unit === customary) return {unit: metric, factor: 1 / factor, offset: -offset / factor};
  }
  return {unit, factor: 1, offset: 0};
}
// The fraction digits a numeric format shows. An option the call gives is kept; a default gives way to it, so a minimum
// alone raises the maximum to it and a maximum alone lowers the minimum to it. Both given with the minimum larger is an
// error.
function fractionDigits({minimum_fraction_digits: minimum, maximum_fraction_digits: maximum}, defaults) {
  if (minimum != null && maximum != null && minimum > maximum) throw new ExpressionError('minimum_fraction_digits is larger than maximum_fraction_digits');
  return {
    minimumFractionDigits: minimum ?? Math.min(defaults.minimumFractionDigits, maximum ?? Infinity),
    maximumFractionDigits: maximum ?? Math.max(defaults.maximumFractionDigits, minimum ?? 0),
  };
}
const wholeUnits = {minimumFractionDigits: 0, maximumFractionDigits: 0};
// A unit is named as the catalog names it, its words joined by `_`; Intl joins them with `-`.
function unitFormatter(unit, unitDisplay, digits, locales) {
  try {
    return new Intl.NumberFormat(locales, {style: 'unit', unit: unit.replaceAll('_', '-'), unitDisplay, ...digits});
  } catch (error) {
    // Older Intl implementations lack a few duration units and data-rate compounds.
    if (!(error instanceof RangeError)) throw error;
    const number = new Intl.NumberFormat(locales, digits);
    if (unit.endsWith('_per_second')) {
      const numerator = unitFormatter(unit.slice(0, -11), unitDisplay, digits, locales);
      return {format: value => numerator.format(value) + '/s'};
    }
    const symbols = {nanosecond: 'ns', microsecond: 'μs'};
    if (!Object.hasOwn(symbols, unit)) throw error;
    return {format: value => number.format(value) + ' ' + symbols[unit]};
  }
}
function formatDuration(seconds, style, digits, locales) {
  if (Math.abs(seconds) < 1) return unitFormatter('millisecond', style, digits, locales).format(seconds * 1000);
  const duration = {};
  let remaining = Math.floor(Math.abs(seconds));
  for (const unit of ['day', 'hour', 'minute', 'second']) {
    const count = Math.floor(remaining / durationInSeconds[unit]);
    if (count) duration[unit + 's'] = count;
    remaining %= durationInSeconds[unit];
    if (Object.keys(duration).length === 2) break;
  }
  if (Intl.DurationFormat) {
    if (seconds < 0) for (const unit of Object.keys(duration)) duration[unit] *= -1;
    return new Intl.DurationFormat(locales, {style}).format(duration);
  }
  if (seconds < 0) duration[Object.keys(duration)[0]] *= -1;
  return new Intl.ListFormat(locales, {style, type: 'unit'}).format(Object.entries(duration).map(([unit, value]) =>
    unitFormatter(unit.slice(0, -1), style, wholeUnits, locales).format(value)));
}
function quantityPresentation({value, unit, style = 'short', ...options}, locales = viewerLocales()) {
  if (value == null) return {value: null};
  const digits = fractionDigits(options, {minimumFractionDigits: 0, maximumFractionDigits: 2});
  const exact = unitFormatter(unit, style, {minimumFractionDigits: digits.minimumFractionDigits, maximumFractionDigits: 20}, locales).format(value);
  let text;
  if (/^(byte|bit)(_per_second)?$/.test(unit)) {
    const [base] = unit.split('_');
    const rate = unit.endsWith('_per_second');
    const scales = ['kilo', 'mega', 'giga', 'tera'];
    const radix = base === 'byte' && !rate ? 1024 : 1000;
    let magnitude = 0;
    let scaled = value;
    while (Math.abs(scaled) >= radix && magnitude < scales.length) {
      scaled /= radix;
      magnitude++;
    }
    const scaledUnit = magnitude ? scales[magnitude - 1] + base : base;
    const displayed = scaledUnit + (rate ? '_per_second' : '');
    text = unitFormatter(displayed, style, digits, locales).format(scaled);
  } else if (Object.hasOwn(durationInSeconds, unit)) {
    const seconds = value * durationInSeconds[unit];
    text = Number.isFinite(seconds) ? formatDuration(seconds, style, digits, locales) : exact;
  } else {
    const conversion = viewerQuantityUnit(unit, locales);
    text = unitFormatter(conversion.unit, style, digits, locales).format(value * conversion.factor + conversion.offset);
  }
  return {value: text, detail: exact === text ? undefined : exact};
}
