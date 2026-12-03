import {
    add,
    del,
    get,
    update,
    '📙 "draft"\\notes' as saveDraft,
} from './actions';

export const App = async () => {
    await add();
    await del();
    await get();
    await update();
    await saveDraft();

    return (
        <h1>RSC App</h1>
    );
};
