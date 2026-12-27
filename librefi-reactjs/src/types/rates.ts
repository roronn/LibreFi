export interface Rate {
    price: number,
    time: number,
    /** Informational customer-facing value; does not set voucher device limits. */
    max_users: number
}

export interface RateType {
    id: number
    rate: Rate
}
