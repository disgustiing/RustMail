import { test } from "node:test";
import assert from "node:assert/strict";

import { accountCanSend, canAttemptSend, gmailCanWrite } from "../src/lib/mailSend.ts";
import { t } from "../src/lib/i18n.ts";

test("accountCanSend allows IMAP account with SMTP settings", () => {
  assert.equal(
    accountCanSend({ smtp: { host: "smtp.example.com" }, backend: "imap" }),
    true,
  );
  assert.equal(accountCanSend({ smtp: null, backend: "imap" }), false);
});

test("accountCanSend allows Gmail only with confirmed gmail.modify", () => {
  const base = { smtp: null, backend: "gmail_rest" };
  assert.equal(accountCanSend({ ...base, gmailPermission: "read_write" }), true);
  assert.equal(accountCanSend({ ...base, gmailPermission: "read_only" }), false);
  assert.equal(accountCanSend({ ...base, gmailPermission: "unknown" }), false);
  assert.equal(gmailCanWrite({ ...base, gmailPermission: "read_write" }), true);
});

test("неопределённая отправка требует отдельного действия перед новой попыткой", () => {
  assert.equal(canAttemptSend("sending"), false);
  assert.equal(canAttemptSend("indeterminate"), false);
  assert.equal(canAttemptSend("sent"), false);
  assert.equal(canAttemptSend("idle"), true);
  assert.equal(canAttemptSend("error"), true);
});

test("предупреждение не утверждает доставку и объясняет проверку перед повтором", () => {
  const warning = t("compose.indeterminate");
  assert.match(warning, /мог принять письмо/);
  assert.match(warning, /«Отправленные»/);
  assert.match(warning, /почту получателя/);
  assert.match(warning, /Перед повторной отправкой/);
  assert.match(t("compose.indeterminateAcknowledged"), /продолжить редактирование/);
});
