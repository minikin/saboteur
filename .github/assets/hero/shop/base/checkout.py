"""Prices are in cents."""


def subtotal(items):
    return sum(price * count for price, count in items)


def checkout(items):
    return subtotal(items) + 490
