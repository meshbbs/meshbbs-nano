// What the board costs a radio, on an emulated Cortex-M4. See bench.py
#include <initializer_list>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

extern "C" {
uint8_t* bbs_input();
const uint8_t* bbs_output();
uint32_t bbs_open(uint32_t), bbs_memory(), bbs_sweep(), bbs_receive(uint32_t, uint64_t, uint32_t), bbs_tick(uint64_t, uint32_t, uint32_t);
uint32_t bbs_ask(const uint8_t*, uint32_t, uint32_t, uint32_t, uint64_t, uint32_t), bbs_heard(uint32_t, uint32_t, uint64_t, uint32_t), bbs_overheard(uint32_t, uint32_t, uint64_t, uint32_t), bbs_account_of(const uint8_t*, uint32_t);
void bbs_login(const uint8_t*, uint32_t), bbs_tidy();
extern uint32_t _stack_bottom, _stack_top;
}

// The emulator's own door to the outside
static int host(int op, const void* a) {
  register int r0 asm("r0") = op;
  register const void* r1 asm("r1") = a;
  asm volatile("bkpt 0xAB" : "+r"(r0) : "r"(r1) : "memory");
  return r0;
}
static void say(const char* f, ...) {
  static char b[300];
  va_list v;
  va_start(v, f);
  vsnprintf(b, sizeof b, f, v);
  va_end(v);
  host(4, b);
}

// Every call of the board is counted: instructions, bytes from the chip, and stack
static volatile uint32_t* const SYST = (uint32_t*)0xE000E010;
struct Cost { uint32_t all, longest, reads, bytes, writes, erased, stack; } cost;

// The chip: 2 MB less 16 KB, like the P1 Pro's. bench.py has filled it
#define SIZE (2097152u - 16384u)
static uint8_t* const chip = (uint8_t*)0x21000000;
extern "C" {
uint32_t bbs_chip_size() { return SIZE; }
uint32_t bbs_chip_read(uint32_t at, uint8_t* to, uint32_t n) { cost.reads++; cost.bytes += n; memcpy(to, chip + at, n); return 1; }
uint32_t bbs_chip_write(uint32_t at, const uint8_t* from, uint32_t n) { cost.writes++; memcpy(chip + at, from, n); return 1; }
uint32_t bbs_chip_erase(uint32_t at) { cost.erased++; memset(chip + at, 0xFF, 4096); return 1; }
void _exit(int) { host(0x18, (void*)0x20026); for (;;); }
int _kill(int, int) { return 0; } int _getpid() { return 1; } int _write(int, char*, int n) { return n; } int _read(int, char*, int) { return 0; }
int _close(int) { return 0; } int _lseek(int, int, int) { return 0; } int _fstat(int, void*) { return 0; } int _isatty(int) { return 1; }
void* _sbrk(int n) { static uint8_t h[16384]; static int u; void* p = h + u; u += n; return p; }
void HardFault() { say("FAULT\n"); _exit(1); }
}

// With PROFILE, a timer interrupts the board and notes where it is
#ifdef PROFILE
#define HERE_MOST 40000
static uint32_t places[HERE_MOST];
static bool counting = false;
static volatile uint32_t* const TIMER = (uint32_t*)0x40000000;   // CMSDK timer 0, 25 MHz
extern "C" void sampled(uint32_t* frame) {
  TIMER[3] = 1;
  uint32_t at = frame[6] / 4;
  if (counting && at < HERE_MOST) places[at]++;
}
extern "C" __attribute__((naked)) void Timer() { asm volatile("mrs r0, msp\n b sampled"); }
#endif

template <class F> static uint32_t __attribute__((noinline)) counted(F f) {
  uint32_t here, *p;
  for (p = &here - 1400; p < &here - 24; p++) *p = 0xC0DEC0DE;
#ifdef PROFILE
  counting = true;
#endif
  uint32_t from = SYST[2];
  uint32_t r = f();
  uint32_t n = (from - SYST[2] & 0xFFFFFF) * 40;   // 25 MHz, and one instruction takes 1 ns
#ifdef PROFILE
  counting = false;
#endif
  for (p = &here - 1400; p < &here - 24 && *p == 0xC0DEC0DE; p++);
  uint32_t stack = (uint8_t*)&here - (uint8_t*)p;
  cost.all += n;
  if (n > cost.longest) cost.longest = n;
  if (stack > cost.stack) cost.stack = stack;
  return r;
}

// The radio's side, in short: see BbsMesh.h in meshbbs-firmware
static uint64_t ms = 0;
static uint32_t START = 1800000000, sent = 0, handed = 0;
static uint8_t cmd[180], cmd_len = 0, inbox[200], in_len = 0;
static uint32_t now() { return START + ms / 1000; }
static const uint8_t* key(uint32_t i) { static uint8_t k[32]; memset(k, 0x5A, 32); i++; memcpy(k, &i, 4); return k; }
static void obey(uint32_t len) {
  if (len < 4) return;
  cmd_len = bbs_output()[1];
  memcpy(cmd, bbs_output() + 3, cmd_len);
}
static void tell(const uint8_t* d, uint8_t n) {
  uint8_t* in = bbs_input();
  in[0] = '>'; in[1] = n; in[2] = 0;
  memcpy(in + 3, d, n);
  obey(counted([&] { return bbs_receive(n + 3, ms, now()); }));
}
static bool reachable = true;
static uint32_t answered = 0;   // the length of the latest answer to an app
static void perform() {
  uint8_t c[180], f[60] = {}, n = cmd_len;
  memcpy(c, cmd, n);
  cmd_len = 0;
  switch (c[0]) {
    case 1: { f[0] = 5; f[1] = 3; uint32_t bw = 62500; memcpy(f + 52, &bw, 4); f[56] = 8; tell(f, 58); break; }
    case 2: {
      sent++;
      f[0] = 6; memcpy(f + 2, &sent, 4); f[6] = 200;
      tell(f, 10);
      if (!reachable) break;
      uint8_t a[5] = {0x82};
      memcpy(a + 1, &sent, 4);
      tell(a, 5);
      break;
    }
    case 4: f[0] = 2; tell(f, 5); f[0] = 4; tell(f, 5); break;
    case 10: if (in_len) { uint8_t m = in_len; in_len = 0; tell(inbox, m); } else { f[0] = 10; tell(f, 1); } break;
    default: tell(f, 1);
  }
}
static void pass(uint32_t t, uint32_t step = 100) {
  for (; t >= step; t -= step) {
    ms += step;
    obey(counted([&] { return bbs_tick(ms, now(), 1); }));
    for (int i = 0; i < 12 && cmd_len; i++) perform();
  }
}
static void write(uint32_t who, const char* t) {
  inbox[0] = 16; memcpy(inbox + 4, key(who), 6); inbox[10] = 0xFF; inbox[11] = 0;
  uint32_t date = now(); memcpy(inbox + 12, &date, 4);
  size_t n = strlen(t); memcpy(inbox + 16, t, n); in_len = 16 + n;
  uint8_t k = 0x83; tell(&k, 1);
  for (int i = 0; i < 12 && cmd_len; i++) perform();
}

template <class F> static void measure(const char* name, F f) {
  cost = {};
#ifdef PROFILE
  memset(places, 0, sizeof places);
#endif
  f();
  say("%s|%u|%u|%u|%u|%u|%u|%u\n", name, (unsigned)cost.all, (unsigned)cost.longest, (unsigned)cost.reads, (unsigned)cost.bytes, (unsigned)cost.writes, (unsigned)cost.erased, (unsigned)cost.stack);
#ifdef PROFILE
  for (uint32_t i = 0; i < HERE_MOST; i++) if (places[i]) say("@%x|%u\n", (unsigned)i * 4, (unsigned)places[i]);
#endif
}
static void ask(const char* name, uint32_t who, const uint8_t* q, uint32_t n) {
  pass(65000, 1000);
  measure(name, [&] { memcpy(bbs_input(), q, n); uint32_t a = counted([&] { return bbs_ask(key(who), n, now(), 156, ms, now()); }); answered = a; if (!a) say("NO ANSWER to %s\n", name); });
}

// A private message from radio to radio, of five blocks. Nobody can open it here
static uint32_t overhear(uint32_t to, uint32_t from, uint32_t number) {
  uint8_t* in = bbs_input();
  memset(in, 0, 5);
  // Over three repeaters
  const uint8_t way[] = {5, 0x09, 3, 1, 2, 3};
  memcpy(in + 4, way, 6);
  uint8_t* p = in + 10;
  p[0] = key(to)[0]; p[1] = key(from)[0];
  for (int i = 2; i < 84; i++) p[i] = i * 7;
  memcpy(p + 40, &number, 4);
  return bbs_overheard(10 + 84, 0, ms, now());
}

int main() {
  SYST[1] = 0xFFFFFF; SYST[2] = 0; SYST[0] = 5;
#ifdef PROFILE
  TIMER[2] = PROFILE; TIMER[1] = PROFILE; TIMER[0] = 9;
  *(volatile uint32_t*)0xE000E100 = 1 << 8;
#endif
  say("memory|%u\n", (unsigned)bbs_memory());
  const uint32_t WHO = 1;   // a user, see bench.py
  measure("Start", [] { if (!counted([] { return bbs_open(7); })) say("THE CHIP DOESN'T WORK\n"); });
  pass(3000);
  // Everything that was waiting goes out first
  uint32_t before;
  do { before = sent; pass(3600000, 1000); } while (sent != before && ms < 200u * 3600000);
  say("handed out|%u\n", (unsigned)sent);
  measure("A call with nothing to do", [] { ms += 100; counted([] { return bbs_tick(ms, now(), 1); }); });
  pass(3600000, 1000);
  measure("An hour with nothing to do", [] { pass(3600000, 1000); });
  measure("Somebody logs in", [&] { counted([&] { bbs_login(key(WHO), 0); return 0; }); pass(10000); });
  pass(3600000, 1000);
  measure("A message for everybody, and handing it out", [&] { write(WHO, "Hello everybody, this is a message of the usual length."); pass(60000); });
  pass(7200000, 1000);
  measure("A private message, and handing it out", [&] { write(WHO, "M user2 Are you coming tonight? We start at seven."); pass(60000); });
  pass(7200000, 1000);
  for (const char* c : {"PING", "R", "M", "K", "USERS", "LINK"}) { pass(120000, 1000); measure(c, [&] { write(WHO, c); }); }
  pass(3600000, 1000);
  const uint8_t hello[] = {1, 0}, everything[] = {2, 0, 1, 0, 0}, mail[] = {2, 1, 1, 0, 0};
  ask("App: which rooms are there", WHO, hello, 2);
  ask("App: the newest of a room", WHO, everything, 5);
  ask("App: the newest private ones", WHO, mail, 5);
  uint8_t who[102] = {6, 100}; for (int i = 0; i < 100; i++) who[i + 2] = i;
  ask("App: 100 names", WHO, who, 102);
  uint16_t day = START / 86400 - 7; uint8_t days[] = {7, 4, (uint8_t)day, (uint8_t)(day >> 8), 0xFF, 0};
  ask("App: 8 days of #Public, the first time", WHO, days, 6);
  ask("App: 8 days of #Public, later", WHO, days, 6);
  uint32_t a = START - 8 * 86400, b = START + 86400; uint8_t sketch[10] = {8, 4}; memcpy(sketch + 2, &a, 4); memcpy(sketch + 6, &b, 4);
  ask("App: a sketch of all of #Public", WHO, sketch, 10);
  a = START - 86400; memcpy(sketch + 2, &a, 4);
  ask("App: a sketch of one day", WHO, sketch, 10);
  measure("A message on #Public", [] { uint32_t d = now(); memcpy(bbs_input(), &d, 4); memcpy(bbs_input() + 4, "Zoe: is anybody there?", 22); counted([] { return bbs_heard(4, 26, ms, now()); }); });
  pass(3600000, 1000);
  reachable = false;   // or it's gone before the app asks
  measure("A private message from radio to radio", [&] { counted([&] { return overhear(3, WHO, 1); }); });
  // Which is a bit more than a minute ago, see ask()
  uint8_t heard[14] = {10, 200, 3, 70, 0, 60, 0, 1, 84, 1, 9, 9}; heard[12] = heard[13] = 9;
  // Found, but if all private messages have their places, there is none for this one
  ask("App: did you hear it", WHO, heard, 14);
  if (bbs_output()[0] != 10 || (bbs_output()[1] != 0 && bbs_output()[1] != 2)) say("NOT FOUND: %u %u\n", bbs_output()[0], bbs_output()[1]);
  // As many from strangers as the board keeps, between as many people as there are, and no
  // radio that takes one
  uint32_t people = 0;
  while (key(people)[0] && bbs_account_of(key(people), 32)) people++;
  for (uint32_t i = 0; i < 900; i++) {
    if (i % 150 == 0) pass(3600000, 1000);
    overhear(i / 12 % people, (i / 12 + 1) % people, 100 + i);
  }
  pass(3600000, 1000);
  measure("... and when somebody has flooded the board", [&] { counted([&] { return overhear(WHO, 4, 2); }); });
  const uint8_t waits[] = {2, 200, 0, 0};
  ask("App: what is waiting", WHO, waits, 4);
  // After a long holiday: as many messages from one to another as there is room for, and then
  // the app of the recipient has some of them
  const uint8_t app[] = {1, 0, 1};
  uint32_t waiting = 0;
  for (uint32_t i = 0; i < 700; i++) {
    pass(40000, 2000);
    overhear(3, WHO, 5000 + i);
    uint8_t h[18] = {10, 200, 3, 1, 0, 0, 0, 1, 84, 2}; uint32_t r = 70000 + i; memcpy(h + 10, &r, 4); h[17] = 1;
    memcpy(bbs_input(), h, 18);
    if (bbs_ask(key(WHO), 18, now(), 156, ms, now()) && bbs_output()[0] == 10 && bbs_output()[1] == 0) waiting++;
  }
  pass(3600000, 1000);
  ask("App: hello", 3, app, 3);
  pass(600000, 1000);
  ask("App: what is waiting, after a holiday", 3, waits, 4);
  uint8_t have[156] = {11}; uint32_t n = 2, id = 0;
  auto number = [](const uint8_t*& p) { uint32_t v = 0, s = 0; do { v |= (*p & 127u) << s; s += 7; } while (*p++ & 128); return v; };
  // Only those from just now. If the mailbox was full before, there are none
  if (waiting >= 10) {
    for (const uint8_t* p = bbs_output() + 2; p < bbs_output() + answered && have[1] < 10;) {
      uint32_t step = number(p); id = id ? id - step : step;
      p += 3; number(p); p++;
      uint32_t receipt; memcpy(&receipt, p, 4); p += 4;
      if (!receipt) continue;   // there was no airtime left to ask about it
      if (receipt < 70000 || receipt >= 70700) { say("NOT ONE OF THEM: %u\n", (unsigned)receipt); break; }
      uint32_t v = id; do { have[n++] = (v & 127) | (v > 127) << 7; v >>= 7; } while (v);
      have[1]++;
    }
    ask("App: some of them are on the phone", 3, have, n);
    if (have[1] < 5 || bbs_output()[1] != have[1]) say("ONLY %u ON THE PHONE\n", (unsigned)bbs_output()[1]);
  }
  say("%u were waiting after the holiday\n", (unsigned)waiting);
  reachable = true;
  while (bbs_sweep());   // which happened long ago
  bbs_tidy();
  measure("Tidying up, and starting again", [] { if (!counted([] { return bbs_open(7); })) say("THE CHIP DOESN'T WORK\n"); });
  measure("... and cleaning the old half, in steps", [] { while (counted([] { return bbs_sweep(); })); });
  _exit(0);
}

extern "C" {
extern uint32_t _sidata, _sdata, _edata, _sbss, _ebss;
void start() {
  *(volatile uint32_t*)0xE000ED88 |= 0xF << 20;
  asm volatile("dsb\nisb");
  uint32_t *s = &_sidata, *d = &_sdata;
  while (d < &_edata) *d++ = *s++;
  for (d = &_sbss; d < &_ebss;) *d++ = 0;
  main();
}
__attribute__((naked, noreturn)) void Reset() { asm volatile("ldr r0,=_stack_top\n mov sp,r0\n bl start"); }
__attribute__((section(".vec"), used)) void* const vectors[] = {(void*)&_stack_top, (void*)Reset, (void*)HardFault, (void*)HardFault, (void*)HardFault, (void*)HardFault, (void*)HardFault,
#ifdef PROFILE
  0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, (void*)Timer
#endif
};
}
