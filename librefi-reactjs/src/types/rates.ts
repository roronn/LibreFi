export interface Rate {
    price: number;
    time: number;
    max_users: number;
}

export interface RateType {
    id: number;
    rate: Rate;
}
