import { expect, test } from '@playwright/test';
import { routes } from '../fixtures/event';
import { blockCdns } from '../helpers/net';
import { TID } from '../helpers/selectors';

test('returning subscriber can request their link by email', async ({ page }) => {
  await blockCdns(page);
  await page.goto(`${routes.subscribe()}?customer_email=subscriber@example.com`);

  const email = page.getByTestId(TID.recoverEmail);
  const submit = page.getByTestId(TID.recoverSubmit);
  await expect(email).toHaveValue('subscriber@example.com');

  await email.fill('not-an-email');
  await expect(submit).toBeDisabled();

  await email.fill('subscriber@example.com');
  await submit.click();

  await expect(page.getByTestId(TID.recoverSent)).toBeVisible();
});
