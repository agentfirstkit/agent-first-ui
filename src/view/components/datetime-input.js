const dateTimePad = value => String(value).padStart(2, '0');
function localDateTimeParts(value) {
  const raw = String(value ?? '');
  if (!/T.*(?:Z|[+-]\d{2}:\d{2})$/i.test(raw)) return raw.includes('T') ? raw.split('T') : [raw, raw];
  const instant = new Date(raw);
  if (!Number.isFinite(instant.getTime())) return ['', ''];
  const date = [String(instant.getFullYear()).padStart(4, '0'), instant.getMonth() + 1, instant.getDate()]
    .map(dateTimePad).join('-');
  const time = [instant.getHours(), instant.getMinutes(), ...(instant.getSeconds() ? [instant.getSeconds()] : [])].map(dateTimePad).join(':');
  return [date, time];
}
function localDateTimeValue(date, time) {
  if (!date || !time) return null;
  const instant = new Date(date + 'T' + time);
  if (!Number.isFinite(instant.getTime())) return null;
  const [localDate, localTime] = localDateTimeParts(instant.toISOString());
  const offset = -instant.getTimezoneOffset();
  const hours = dateTimePad(Math.floor(Math.abs(offset) / 60));
  const minutes = dateTimePad(Math.abs(offset) % 60);
  const clock = localTime.length === 5 ? localTime + ':00' : localTime;
  return localDate + 'T' + clock + (offset < 0 ? '-' : '+') + hours + ':' + minutes;
}
defineComponent('DateTimeInput', 'view-datetimeinput', ctx => {
  const {c, el, surface, base, bind, label: renderLabel, describe, checks} = ctx;
  const form = document.createElement('form');
  form.addEventListener('submit', event => event.preventDefault());
  const wrapper = document.createElement('label');
  renderLabel(wrapper);
  const date = document.createElement('input'), time = document.createElement('input');
  date.type = 'date';
  time.type = 'time';
  time.step = '1';
  date.setAttribute('aria-label', label('date_aria_label'));
  time.setAttribute('aria-label', label('time_aria_label'));
  // A date takes only the date control, a time only the time control, a date-time both.
  const useDate = c.kind !== 'time', useTime = c.kind !== 'date';
  for (const key of ['min', 'max']) {
    if (c[key] == null) continue;
    bind(c[key], surface, base, value => {
      const [day, clock] = localDateTimeParts(value);
      if (/^\d{4}-/.test(day)) date.setAttribute(key, day);
      else date.removeAttribute(key);
      if (/^\d{2}:/.test(clock)) time.setAttribute(key, clock);
      else time.removeAttribute(key);
    });
  }
  if (useDate) {
    ctx.name(date, useTime ? label('date_aria_label') : undefined);
    wrapper.append(date);
  }
  if (useTime) {
    ctx.name(time, useDate ? label('time_aria_label') : undefined);
    wrapper.append(time);
  }
  form.append(wrapper);
  el.append(form);
  bind(c.value, surface, base, value => {
    const [day, clock] = localDateTimeParts(value);
    if (useDate) date.value = day;
    if (useTime) time.value = clock;
  });
  const update = () => {
    const path = bindingPointer(c.value, base);
    if (path === null) return;
    // Nothing chosen is written as null, the same as a path that holds nothing; half of a date and time is not written.
    const empty = (!useDate || !date.value) && (!useTime || !time.value);
    if (!empty && useDate && useTime && (!date.value || !time.value)) return;
    const value = empty ? null : useDate && useTime ? localDateTimeValue(date.value, time.value) : useDate ? date.value : time.value;
    editModel(surface, path, value);
  };
  date.addEventListener('input', update);
  time.addEventListener('input', update);
  const controls = wrapper.querySelectorAll('input');
  describe(el, ...controls);
  checks(...controls);
});
