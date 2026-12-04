export interface SignedInUser {
    login: string;
    name: string | null;
    avatar_url: string | null;
}

export interface SharedProps {
    status: string | null;
    user: SignedInUser | null;
    [key: string]: unknown;
}
