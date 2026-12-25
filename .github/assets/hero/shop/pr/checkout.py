"""Prices are in cents."""


def subtotal(items):
    return sum(price * count for price, count in items)


def checkout(items, coupon=None):
    total = subtotal(items)
    if coupon == "SAVE10":
        total -= total // 10
    if total < 5000:
        total += 490
    return total
